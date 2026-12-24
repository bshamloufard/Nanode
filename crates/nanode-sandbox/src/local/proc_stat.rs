//! What `/proc/<pid>/stat` says of a process: the one place its fields are
//! counted.

/// Of one process, the fields the provider goes by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ProcStat {
    pub(super) pid: i32,
    /// The state letter: `T` stopped, `Z` a zombie.
    pub(super) state: char,
    pub(super) parent: i32,
    pub(super) group: i32,
    pub(super) session: i32,
    /// Field 22, in clock ticks since boot. With the id it names one
    /// process: a later one with the same id started later.
    pub(super) start: Option<u64>,
}

impl ProcStat {
    /// Reads a `stat` line. The command name is in parentheses and may
    /// contain anything, so fields are counted from the last `)`.
    pub(super) fn parse(stat: &str) -> Option<Self> {
        let pid = stat.split_whitespace().next()?.parse().ok()?;
        let mut fields = stat[stat.rfind(')')? + 1..].split_whitespace();
        Some(Self {
            pid,
            state: fields.next()?.chars().next()?,
            parent: fields.next()?.parse().ok()?,
            group: fields.next()?.parse().ok()?,
            session: fields.next()?.parse().ok()?,
            // Fields 3 to 6 are read; field 22 is the 16th after them.
            start: fields.nth(15).and_then(|f| f.parse().ok()),
        })
    }

    /// Of process `pid`; `None` once it is gone.
    pub(super) fn read(pid: i32) -> Option<Self> {
        Self::parse(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }

    /// Of this very process.
    pub(super) fn own() -> Option<Self> {
        Self::parse(&std::fs::read_to_string("/proc/self/stat").ok()?)
    }

    /// Of every live process: zombies are left out, and so is one that ends
    /// between being listed and being read.
    pub(super) fn all_live() -> Vec<Self> {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| Self::read(entry.file_name().to_str()?.parse().ok()?))
            .filter(|p| !matches!(p.state, 'Z' | 'X' | 'x'))
            .collect()
    }
}
