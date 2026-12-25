//! Hand off a running instance only after the OS wait succeeds.
use std::io;

#[derive(Default)]
pub(super) struct Retirement { pub pending: bool }

impl Retirement {
    pub fn take<T>(&mut self, live: &mut Option<T>, confirm: impl FnOnce(&T) -> io::Result<()>) -> io::Result<Option<T>> {
        if let Some(process) = live.as_ref() {
            self.pending = true;
            confirm(process)?;
        }
        self.pending = false;
        Ok(live.take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_or_wait_error_preserves_original_owner_until_positive_exit() {
        let mut stop = Retirement::default();
        let mut live = Some(42);
        for reason in [io::ErrorKind::TimedOut, io::ErrorKind::PermissionDenied] {
            assert_eq!(stop.take(&mut live, |_| Err(reason.into())).unwrap_err().kind(), reason);
            assert_eq!(live, Some(42));
            assert!(stop.pending);
        }
        assert_eq!(stop.take(&mut live, |pid| { assert_eq!(*pid,42); Ok(()) }).unwrap(),Some(42));
        assert_eq!(live, None);
        assert!(!stop.pending);
        assert!(stop.take(&mut live, |_| unreachable!()).unwrap().is_none());
    }
}
