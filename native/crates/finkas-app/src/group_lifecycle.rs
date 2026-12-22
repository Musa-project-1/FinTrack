#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LedgerAvailability {
    Empty,
    Loading,
    Cached,
    Fresh,
    Unavailable,
}

impl LedgerAvailability {
    pub fn ledger_ready(self) -> bool {
        matches!(self, Self::Cached | Self::Fresh)
    }

    pub fn ledger_unavailable(self) -> bool {
        self == Self::Unavailable
    }

    pub fn fetch_failed(self) -> Self {
        match self {
            Self::Fresh | Self::Cached => Self::Cached,
            Self::Empty => Self::Empty,
            _ => Self::Unavailable,
        }
    }

    pub fn status(self, online: bool) -> &'static str {
        match self {
            Self::Empty => "Akses grup diperlukan",
            Self::Loading => "Memuat data grup…",
            Self::Cached if online => "Menampilkan data tersimpan",
            Self::Cached => "Mode Offline · Menampilkan Cache",
            Self::Fresh => "Terhubung · Siap Offline",
            Self::Unavailable => "Mode Offline · Data grup belum tersedia",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EventContext {
    pub group_id: String,
    pub group_epoch: u64,
    pub auth_epoch: u64,
}

impl EventContext {
    pub fn matches(&self, group_id: &str, group_epoch: u64, auth_epoch: u64) -> bool {
        self.group_id == group_id
            && self.group_epoch == group_epoch
            && self.auth_epoch == auth_epoch
    }

    pub fn accepts_fetch(&self, current: &Self, seq: u64, latest: u64, authorized: bool) -> bool {
        self == current && seq == latest && authorized
    }
}

#[cfg(test)]
mod tests {
    use super::{EventContext, LedgerAvailability::*};

    #[test]
    fn uncached_destination_never_inherits_previous_readiness() {
        assert!(Cached.ledger_ready());
        assert!(!Loading.ledger_ready());
        assert!(!Loading.ledger_unavailable());
        let offline = Loading.fetch_failed();
        assert!(offline.ledger_unavailable());
        assert!(!offline.ledger_ready());
        assert_eq!(
            offline.status(false),
            "Mode Offline · Data grup belum tersedia"
        );
        assert_eq!(Fresh.fetch_failed(), Cached);
        assert_eq!(
            Cached.fetch_failed().status(false),
            "Mode Offline · Menampilkan Cache"
        );
        assert!(!Empty.fetch_failed().ledger_ready());
        assert!(Fresh.ledger_ready());
    }

    #[test]
    fn fetch_requires_current_authorized_group_auth_and_sequence() {
        let a = EventContext {
            group_id: "A".into(),
            group_epoch: 1,
            auth_epoch: 2,
        };
        assert!(a.accepts_fetch(&a, 4, 4, true));
        assert!(!a.accepts_fetch(&a, 3, 4, true));
        assert!(!a.accepts_fetch(&a, 4, 4, false));
        assert!(!a.matches("B", 2, 2));
        assert!(!a.matches("A", 3, 2));
        assert!(!a.matches("A", 1, 3));
    }
}
