//! Orca's unread count on the Dock icon: the threads that the Activity bell counts.

pub(crate) const LABEL: &str = "Unread count on Dock icon";

impl crate::Desktop {
    /// Tells the Dock when the count changed. macOS takes the badge off when the app ends.
    pub(crate) fn sync_dock_badge(&mut self) {
        let on = self.settings.dock_unread_badge;
        let badge = text(if on { self.unread_threads() } else { 0 });
        if self.dock_badge != badge {
            show(&badge);
            self.dock_badge = badge;
        }
    }
}

fn text(unread: usize) -> String {
    match unread {
        0 => String::new(),
        1..=99 => unread.to_string(),
        _ => "99+".to_owned(),
    }
}

/// A test only looks at what the Dock would be told.
#[cfg(test)]
fn show(_: &str) {}

#[cfg(not(test))]
fn show(badge: &str) {
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        let badge = (!badge.is_empty()).then(|| objc2_foundation::NSString::from_str(badge));
        objc2_app_kit::NSApplication::sharedApplication(mtm)
            .dockTile()
            .setBadgeLabel(badge.as_deref());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_count_past_99_is_cut_short_and_none_shows_no_badge() {
        let shown = [0, 1, 99, 100, 5000].map(super::text);
        assert_eq!(shown, ["", "1", "99", "99+", "99+"]);
    }
}
