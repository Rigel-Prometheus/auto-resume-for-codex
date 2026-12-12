//! Which of Codex's windows the overlay follows. Pure logic, tested everywhere.
//!
//! Codex can show small extra windows (About, an update prompt) in front of
//! its main one. Those are never what the overlay should sit on, so a window
//! much smaller than Codex's largest one is passed over.
#![cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]

/// A window at least this share of the largest one's area counts as a main
/// window. Two similar main windows both pass; a dialog does not.
const MAIN_SHARE: f64 = 0.5;

/// The first window in `ordered` (most preferred first, e.g. focused, then the
/// rest front to back; repeats are fine) whose area is at least half of the
/// largest area in the list. Empty areas never count.
pub(crate) fn main_window<T: Copy>(ordered: &[(T, f64)]) -> Option<T> {
    let largest = ordered.iter().map(|&(_, a)| a).fold(0.0_f64, f64::max);
    if largest <= 0.0 {
        return None;
    }
    ordered
        .iter()
        .find(|&&(_, a)| a > 0.0 && a >= largest * MAIN_SHARE)
        .map(|&(w, _)| w)
}

#[cfg(test)]
mod tests {
    use super::main_window;

    #[test]
    fn the_focused_main_window_wins() {
        assert_eq!(main_window(&[(1, 1200.0 * 800.0), (2, 1000.0 * 700.0)]), Some(1));
    }

    #[test]
    fn a_small_dialog_in_front_is_passed_over() {
        // About (focused) in front of the main window.
        assert_eq!(main_window(&[(1, 280.0 * 300.0), (2, 1200.0 * 800.0)]), Some(2));
    }

    #[test]
    fn a_lone_small_window_is_still_followed() {
        assert_eq!(main_window(&[(1, 500.0 * 400.0)]), Some(1));
    }

    #[test]
    fn empty_windows_never_count() {
        assert_eq!(main_window::<u8>(&[]), None);
        assert_eq!(main_window(&[(1, 0.0)]), None);
    }
}
