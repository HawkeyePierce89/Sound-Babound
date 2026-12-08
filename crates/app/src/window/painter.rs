//! The main window's surface: a winit window with an OpenGL context and
//! surface (through `glutin-winit`), drawn by `egui_glow`'s painter, with
//! `egui-winit` turning window events into egui input. This follows
//! `egui_glow`'s `pure_glow` example (and eframe's glow integration), with
//! errors returned instead of panics.
//!
//! A [`WindowPainter`] is created with the window and dropped with it: hiding
//! the window destroys the window, its context and its surface on every
//! platform. The `egui::Context` is the shell's and outlives every window;
//! each new painter makes it upload its font atlas again, since the old
//! painter's textures went with the old GL context.
//!
//! Only this file and the view (`view/`) know egui; only this file knows
//! glutin. The clear colour is the active theme's `bg` token, through
//! [`tokens::clear_color`].

use std::ffi::CString;
use std::num::NonZeroU32;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use egui::{TexturesDelta, ViewportId};
use egui_winit::EventResponse;
use glutin::config::{Config, ConfigTemplateBuilder};
use glutin::context::{
    ContextApi, ContextAttributesBuilder, NotCurrentGlContext as _, PossiblyCurrentContext,
};
use glutin::display::{GetGlDisplay as _, GlDisplay as _};
use glutin::surface::{
    GlSurface as _, Surface, SurfaceAttributesBuilder, SwapInterval, WindowSurface,
};
use glutin_winit::{ApiPreference, DisplayBuilder};
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::raw_window_handle::HasWindowHandle as _;
use winit::window::{Window, WindowAttributes};

use crate::window::tokens::{self, Token};
use crate::window::view::theme;

/// One window with its GL context and surface, and egui's painter and
/// input state for it. The fields drop in order: the painter's GL objects
/// (destroyed in [`Drop`]), the surface and the context, then the window.
pub struct WindowPainter {
    painter: egui_glow::Painter,
    state: egui_winit::State,
    /// The last frame's output, painted by [`WindowPainter::paint`].
    shapes: Vec<egui::epaint::ClippedShape>,
    pixels_per_point: f32,
    textures_delta: TexturesDelta,
    /// Whether the window was shown: it is created hidden and shown after
    /// its first frame, so it never flashes an empty surface.
    shown: bool,
    gl_surface: Surface<WindowSurface>,
    gl_context: PossiblyCurrentContext,
    window: Window,
}

impl WindowPainter {
    /// Creates the window described by `attributes` (shown after the first
    /// [`paint`](WindowPainter::paint)) with its GL context and surface, and
    /// a painter drawing `ctx` into it.
    pub fn create(
        event_loop: &ActiveEventLoop,
        attributes: WindowAttributes,
        ctx: &egui::Context,
    ) -> Result<WindowPainter> {
        let attributes = attributes.with_visible(false);
        let template = ConfigTemplateBuilder::new()
            .prefer_hardware_accelerated(None)
            .with_depth_size(0)
            .with_stencil_size(0)
            .with_transparency(false);
        // glutin-winit's picker must return a config; it only panics (in
        // `pick_config`) when the display offers none, so that panic is
        // caught and becomes an error: the app keeps running without a
        // window.
        let built = panic::catch_unwind(AssertUnwindSafe(|| {
            DisplayBuilder::new()
                .with_preference(ApiPreference::FallbackEgl)
                .with_window_attributes(Some(attributes.clone()))
                .build(event_loop, template, pick_config)
                .map_err(|err| anyhow!("{err}"))
        }))
        .map_err(|_| anyhow!("the display offers no OpenGL configuration"))?;
        let (window, gl_config) = built.context("could not set up OpenGL for the window")?;
        let gl_display = gl_config.display();

        let raw_handle = match &window {
            Some(window) => Some(window.window_handle()?.as_raw()),
            None => None,
        };
        let context_attributes = ContextAttributesBuilder::new().build(raw_handle);
        // A core context first, then OpenGL ES, as eframe does.
        let fallback_attributes = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::Gles(None))
            .build(raw_handle);
        // SAFETY: the raw window handle, if any, belongs to `window`, which
        // outlives the context (it is dropped after it).
        let not_current = unsafe {
            gl_display
                .create_context(&gl_config, &context_attributes)
                .or_else(|_| gl_display.create_context(&gl_config, &fallback_attributes))
        }
        .context("could not create an OpenGL context")?;

        let window = match window {
            Some(window) => window,
            None => glutin_winit::finalize_window(event_loop, attributes, &gl_config)
                .context("could not create the window")?,
        };
        let (width, height) = surface_size(window.inner_size());
        let surface_attributes = SurfaceAttributesBuilder::<WindowSurface>::new().build(
            window.window_handle()?.as_raw(),
            width,
            height,
        );
        // SAFETY: the surface is created for `window`, which outlives it.
        let gl_surface =
            unsafe { gl_display.create_window_surface(&gl_config, &surface_attributes) }
                .context("could not create the window's OpenGL surface")?;
        let gl_context = not_current
            .make_current(&gl_surface)
            .context("could not make the OpenGL context current")?;
        if let Err(err) =
            gl_surface.set_swap_interval(&gl_context, SwapInterval::Wait(NonZeroU32::MIN))
        {
            tracing::debug!("cannot turn on vsync: {err}");
        }

        // SAFETY: the loader asks the display of the context just made
        // current, on this thread.
        let gl = unsafe {
            glow::Context::from_loader_function(|name| match CString::new(name) {
                Ok(name) => gl_display.get_proc_address(&name),
                Err(_) => std::ptr::null(),
            })
        };
        let painter = egui_glow::Painter::new(Arc::new(gl), "", None, true)
            .map_err(|err| anyhow!("could not start the window's painter: {err}"))?;
        let state = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(painter.max_texture_side()),
        );
        // The context's font atlas was uploaded to an earlier painter, if
        // any: rebuilding the fonts sends it whole to this one.
        ctx.set_font_providers(Vec::new());

        Ok(WindowPainter {
            painter,
            state,
            shapes: Vec::new(),
            pixels_per_point: window.scale_factor() as f32,
            textures_delta: TexturesDelta::default(),
            shown: false,
            gl_surface,
            gl_context,
            window,
        })
    }

    /// The window.
    pub fn window(&self) -> &Window {
        &self.window
    }

    /// Feeds a window event to egui; the response says whether egui wants
    /// a repaint and whether it consumed the event.
    pub fn on_window_event(&mut self, event: &WindowEvent) -> EventResponse {
        if let WindowEvent::Resized(size) = event {
            let (width, height) = surface_size(*size);
            self.gl_surface.resize(&self.gl_context, width, height);
        }
        self.state.on_window_event(&self.window, event)
    }

    /// Runs one egui pass: `run_ui` draws into the root `Ui` and gets the
    /// window (the file picker's parent). Returns how long egui wants to
    /// wait before the next frame (`Duration::MAX` for no repaint).
    pub fn run(&mut self, mut run_ui: impl FnMut(&mut egui::Ui, &Window)) -> Duration {
        let input = self.state.take_egui_input(&self.window);
        let ctx = self.state.egui_ctx().clone();
        let window = &self.window;
        let output = ctx.run_ui(input, |ui| run_ui(ui, window));
        let delay = output
            .viewport_output
            .get(&ViewportId::ROOT)
            .map_or(Duration::MAX, |viewport| viewport.repaint_delay);
        self.state
            .handle_platform_output(&self.window, output.platform_output);
        self.shapes = output.shapes;
        self.pixels_per_point = output.pixels_per_point;
        self.textures_delta.append(output.textures_delta);
        delay
    }

    /// Whether the window has been shown (after its first frame).
    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// Paints the last pass and presents it; the first frame shows the
    /// window. Returns whether this frame showed it.
    pub fn paint(&mut self) -> Result<bool> {
        let shapes = std::mem::take(&mut self.shapes);
        let mut textures_delta = std::mem::take(&mut self.textures_delta);
        for (id, deltas) in textures_delta.set.drain() {
            for delta in &deltas {
                self.painter.set_texture(id, delta);
            }
        }
        let ctx = self.state.egui_ctx();
        let primitives = ctx.tessellate(shapes, self.pixels_per_point);
        let size: [u32; 2] = self.window.inner_size().into();
        let bg = tokens::color(theme::active_theme(ctx), Token::Bg);
        self.painter.clear(size, tokens::clear_color(bg.rgb));
        self.painter
            .paint_primitives(size, self.pixels_per_point, &primitives);
        for id in textures_delta.free.drain() {
            self.painter.free_texture(id);
        }
        self.gl_surface
            .swap_buffers(&self.gl_context)
            .context("could not present the window's frame")?;
        if self.shown {
            return Ok(false);
        }
        self.shown = true;
        self.window.set_visible(true);
        Ok(true)
    }
}

impl Drop for WindowPainter {
    /// Frees the painter's GL objects while its context is still current;
    /// the surface, the context and the window drop after.
    fn drop(&mut self) {
        self.painter.destroy();
    }
}

/// The first config the display offers (glutin-winit lists the best first,
/// as eframe and `pure_glow` take it). Panics on an empty list, which
/// [`WindowPainter::create`] catches.
fn pick_config(mut configs: Box<dyn Iterator<Item = Config> + '_>) -> Config {
    match configs.next() {
        Some(config) => config,
        None => panic!("the display offers no OpenGL configuration"),
    }
}

/// A window size as a surface size, at least one pixel each way (a
/// minimized window reports zero).
fn surface_size(size: PhysicalSize<u32>) -> (NonZeroU32, NonZeroU32) {
    (
        NonZeroU32::new(size.width).unwrap_or(NonZeroU32::MIN),
        NonZeroU32::new(size.height).unwrap_or(NonZeroU32::MIN),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minimized_window_still_has_a_one_pixel_surface() {
        assert_eq!(
            surface_size(PhysicalSize::new(0, 0)),
            (NonZeroU32::MIN, NonZeroU32::MIN)
        );
        let (width, height) = surface_size(PhysicalSize::new(600, 620));
        assert_eq!((width.get(), height.get()), (600, 620));
    }
}
