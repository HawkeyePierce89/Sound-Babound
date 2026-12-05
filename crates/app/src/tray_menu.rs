//! The tray icon and its menu, shared by every OS: [`IconTray`] shows a
//! [`TrayModel`] through `tray-icon`.
//!
//! It must live on the thread that runs the tray's event loop: the main
//! thread on macOS and Windows (created once the winit loop runs), the GTK
//! thread on Linux (see `platform/linux.rs`). Menu clicks reach the loop
//! through `MenuEvent::set_event_handler`, which the shell installs.

use anyhow::{Context, Result};
use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};

use crate::platform;
use crate::tray::{TrayEntry, TrayHost, TrayModel};

/// Tooltip of the tray icon.
const TOOLTIP: &str = "Sound-Babound";

/// The tray icon, showing a [`TrayModel`].
pub struct IconTray {
    icon: TrayIcon,
    /// The model the menu shows.
    model: TrayModel,
    /// The menu's items, one per entry of `model` (`None` for a separator).
    items: Vec<Option<MenuItem>>,
}

impl IconTray {
    /// Creates the tray icon with the menu of `model`.
    pub fn create(model: &TrayModel) -> Result<IconTray> {
        let (menu, items) = build_menu(model)?;
        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(TOOLTIP);
        let icon = platform::with_tray_icon(builder)?
            .build()
            .context("failed to create the tray icon")?;
        Ok(IconTray {
            icon,
            model: model.clone(),
            items,
        })
    }
}

impl TrayHost for IconTray {
    /// Updates texts and enabled states in place while the entries keep
    /// their ids and order (a mic status change, the mic toggle), so an open
    /// menu is not replaced; otherwise builds a new menu.
    fn set_model(&mut self, model: &TrayModel) {
        if *model == self.model {
            return;
        }
        if self.model.same_shape(model) {
            for ((old, new), item) in self
                .model
                .entries
                .iter()
                .zip(&model.entries)
                .zip(&self.items)
            {
                if let (TrayEntry::Item(old), TrayEntry::Item(new), Some(item)) = (old, new, item) {
                    if old.text != new.text {
                        item.set_text(&new.text);
                    }
                    if old.enabled != new.enabled {
                        item.set_enabled(new.enabled);
                    }
                }
            }
        } else {
            match build_menu(model) {
                Ok((menu, items)) => {
                    self.icon.set_menu(Some(Box::new(menu)));
                    self.items = items;
                }
                Err(err) => {
                    tracing::error!("{err:#}; the tray menu was not updated");
                    return;
                }
            }
        }
        self.model = model.clone();
    }
}

/// Builds the tray menu of `model`, with its items in entry order (`None`
/// for a separator).
fn build_menu(model: &TrayModel) -> Result<(Menu, Vec<Option<MenuItem>>)> {
    let menu = Menu::new();
    let mut items = Vec::with_capacity(model.entries.len());
    for entry in &model.entries {
        match entry {
            TrayEntry::Separator => {
                menu.append(&PredefinedMenuItem::separator())?;
                items.push(None);
            }
            TrayEntry::Item(entry) => {
                let item = match &entry.id {
                    Some(id) => MenuItem::with_id(id.as_str(), &entry.text, entry.enabled, None),
                    None => MenuItem::new(&entry.text, entry.enabled, None),
                };
                menu.append(&item)?;
                items.push(Some(item));
            }
        }
    }
    Ok((menu, items))
}
