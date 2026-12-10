//! The main window's full mic report: the collapsible panel the indicator
//! chip opens. Pure.
//!
//! [`ReportPanel`] holds the [`ReportRefresher`] (when to probe) and the
//! last report shown. The shell runs the probes on the `ProbeWorker` and
//! hands the results back through [`ReportPanel::finished`]; only a current
//! result (requested while the panel was open and the config unchanged)
//! replaces the text.

use std::time::Instant;

use crate::lang::Lang;
use crate::mic_report::{MicReport, ProbeResult, ReportRefresher, format_mic_check};
use crate::text::Text;

/// What the report panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportText<'a> {
    /// No probe has come back since the panel opened.
    Checking,
    /// The last current report.
    Report(&'a MicReport),
}

/// The full mic report's panel; see the module docs.
#[derive(Debug)]
pub struct ReportPanel {
    refresher: ReportRefresher,
    report: Option<MicReport>,
    /// The platform's advice for a virtual device that is not found.
    missing_hint: Text,
    /// The language the report is rendered in.
    lang: Lang,
}

impl ReportPanel {
    pub fn new(missing_hint: Text, lang: Lang) -> ReportPanel {
        ReportPanel {
            refresher: ReportRefresher::new(),
            report: None,
            missing_hint,
            lang,
        }
    }

    /// Whether the panel is open.
    pub fn is_open(&self) -> bool {
        self.refresher.shown()
    }

    /// The indicator chip was clicked: opens the panel (a probe is due at
    /// once) or collapses it.
    pub fn toggle(&mut self) {
        if self.is_open() {
            self.close();
        } else {
            self.refresher.show();
        }
    }

    /// Collapses the panel (also when the window is hidden): no more
    /// probes, a probe in flight is dropped when it ends, and the next
    /// opening shows "checking" until a fresh report comes.
    pub fn close(&mut self) {
        self.refresher.hide();
        self.report = None;
    }

    /// The config changed: the next probe is due at once, and one in flight
    /// is stale. The shown text stays until the fresh one comes.
    pub fn invalidate(&mut self) {
        self.refresher.invalidate();
    }

    /// The id of a probe to request now, if one is due.
    pub fn poll(&mut self, now: Instant) -> Option<u64> {
        self.refresher.poll(now)
    }

    /// When the next probe is due, for the loop's deadline.
    pub fn next_due(&self, now: Instant) -> Option<Instant> {
        self.refresher.next_due(now)
    }

    /// A probe came back at `now`: a current one replaces the text. Returns
    /// whether it did.
    pub fn finished(&mut self, result: ProbeResult, now: Instant) -> bool {
        if !self.refresher.finished(result.id, now) {
            return false;
        }
        self.report = Some(format_mic_check(
            &result.check,
            self.missing_hint.clone(),
            self.lang,
        ));
        true
    }

    /// What the panel shows.
    pub fn text(&self) -> ReportText<'_> {
        match &self.report {
            Some(report) => ReportText::Report(report),
            None => ReportText::Checking,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use babound_engine::{BuildError, MicProbe};

    use super::*;
    use crate::config::MicConfig;
    use crate::mic_report::{MicCheck, REPORT_INTERVAL};
    use crate::platform::MicrophoneAccess;

    const HINT: Text = Text::MissingHintOther;

    fn result(id: u64, device: &str) -> ProbeResult {
        ProbeResult {
            id,
            check: MicCheck {
                config: Some(PathBuf::from("/cfg/config.toml")),
                notes: Vec::new(),
                mic: MicConfig {
                    enabled: true,
                    virtual_device: device.to_string(),
                    device_prefer: None,
                    ..MicConfig::default()
                },
                device_uid: None,
                access: MicrophoneAccess::Granted,
                probe: MicProbe {
                    sink: Err(BuildError::DeviceNotFound(device.into())),
                    capture: None,
                    excluded_default: None,
                },
            },
        }
    }

    fn shown(panel: &ReportPanel) -> Option<String> {
        match panel.text() {
            ReportText::Checking => None,
            ReportText::Report(report) => Some(report.text.clone()),
        }
    }

    #[test]
    fn a_closed_panel_never_probes() {
        let mut panel = ReportPanel::new(HINT, Lang::En);
        let now = Instant::now();
        assert!(!panel.is_open());
        assert_eq!(panel.poll(now), None);
        assert_eq!(panel.next_due(now), None);
        assert_eq!(panel.text(), ReportText::Checking);
    }

    #[test]
    fn opening_probes_at_once_and_shows_the_formatted_report() {
        let mut panel = ReportPanel::new(HINT, Lang::En);
        let now = Instant::now();
        panel.toggle();
        assert!(panel.is_open());
        assert_eq!(panel.next_due(now), Some(now));
        let id = panel.poll(now).unwrap();
        // One probe at a time.
        assert_eq!(panel.poll(now), None);
        assert_eq!(panel.text(), ReportText::Checking);

        assert!(panel.finished(result(id, "BlackHole"), now));
        let text = shown(&panel).unwrap();
        assert!(text.contains("Virtual device: not found"), "{text}");
        assert!(text.contains(&HINT.render(Lang::En)), "{text}");
        assert_eq!(panel.next_due(now), Some(now + REPORT_INTERVAL));
    }

    #[test]
    fn the_report_is_rendered_in_the_view_language() {
        let mut panel = ReportPanel::new(HINT, Lang::Ru);
        let now = Instant::now();
        panel.toggle();
        let id = panel.poll(now).unwrap();
        assert!(panel.finished(result(id, "BlackHole"), now));
        let text = shown(&panel).unwrap();
        assert!(
            text.contains("Виртуальное устройство: не найдено\n"),
            "{text}"
        );
        assert!(text.contains(&HINT.render(Lang::Ru)), "{text}");
        assert!(!text.contains("Virtual device"), "{text}");
    }

    #[test]
    fn collapsing_drops_the_report_and_the_probe_in_flight() {
        let mut panel = ReportPanel::new(HINT, Lang::En);
        let now = Instant::now();
        panel.toggle();
        let first = panel.poll(now).unwrap();
        assert!(panel.finished(result(first, "BlackHole"), now));
        let later = now + REPORT_INTERVAL;
        let second = panel.poll(later).unwrap();

        panel.toggle();
        assert!(!panel.is_open());
        assert_eq!(panel.text(), ReportText::Checking);
        assert!(!panel.finished(result(second, "BlackHole"), later));
        assert_eq!(panel.text(), ReportText::Checking);

        // Reopened: "checking" until a fresh probe comes back.
        panel.toggle();
        assert_eq!(panel.text(), ReportText::Checking);
        let third = panel.poll(later).unwrap();
        assert!(panel.finished(result(third, "Cable"), later));
        assert!(shown(&panel).unwrap().contains("Cable"));
    }

    #[test]
    fn closing_on_hide_drops_the_report_and_the_probe_in_flight() {
        let mut panel = ReportPanel::new(HINT, Lang::En);
        let now = Instant::now();
        // Closing a closed panel changes nothing.
        panel.close();
        assert!(!panel.is_open());

        panel.toggle();
        let first = panel.poll(now).unwrap();
        assert!(panel.finished(result(first, "BlackHole"), now));
        let later = now + REPORT_INTERVAL;
        let second = panel.poll(later).unwrap();

        panel.close();
        assert!(!panel.is_open());
        assert_eq!(panel.text(), ReportText::Checking);
        assert_eq!(panel.poll(later), None);
        assert_eq!(panel.next_due(later), None);
        assert!(!panel.finished(result(second, "BlackHole"), later));
        assert_eq!(panel.text(), ReportText::Checking);
    }

    #[test]
    fn a_config_change_makes_the_probe_in_flight_stale() {
        let mut panel = ReportPanel::new(HINT, Lang::En);
        let now = Instant::now();
        panel.toggle();
        let first = panel.poll(now).unwrap();
        assert!(panel.finished(result(first, "BlackHole"), now));
        let later = now + REPORT_INTERVAL;
        let second = panel.poll(later).unwrap();

        panel.invalidate();
        assert!(!panel.finished(result(second, "Old"), later));
        // The old text stays until the fresh one, which is due at once.
        assert!(shown(&panel).unwrap().contains("BlackHole"));
        let third = panel.poll(later).unwrap();
        assert!(panel.finished(result(third, "New"), later));
        assert!(shown(&panel).unwrap().contains("New"));
    }
}
