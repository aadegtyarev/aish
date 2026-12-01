//! aish under the name of the program in its foreground: tmux and the like read
//! the command line of the outer tty's foreground process, which is always aish.

use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::FileExt;

pub struct ProcTitle {
    mem: File,
    start: u64,
    /// The argv area as it was.
    own: Vec<u8>,
    shell: i32,
    shell_cmdline: Vec<u8>,
    /// The foreground group the name is for.
    pgrp: i32,
}

/// `argv[0]` without its directory and a login shell's `-`.
fn name(cmdline: &[u8]) -> &[u8] {
    let arg = cmdline.split(|&b| b == 0).next().unwrap_or_default();
    let base = arg.rsplit(|&b| b == b'/').next().unwrap_or_default();
    base.strip_prefix(b"-").unwrap_or(base)
}

/// `name` padded with NULs to `len`; `None` if it is empty or does not fit.
fn padded(name: &[u8], len: usize) -> Option<Vec<u8>> {
    (!name.is_empty() && name.len() < len).then(|| {
        let mut v = name.to_vec();
        v.resize(len, 0);
        v
    })
}

impl ProcTitle {
    pub fn new(shell: i32) -> Option<ProcTitle> {
        let stat = fs::read_to_string("/proc/self/stat").ok()?;
        // fields 48 and 49 (arg_start, arg_end); after `(comm)` comes field 3
        let mut f = stat.rsplit_once(')')?.1.split_whitespace().skip(45);
        let start: u64 = f.next()?.parse().ok()?;
        let end: u64 = f.next()?.parse().ok()?;
        let mem = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/proc/self/mem")
            .ok()?;
        let mut own = vec![0; usize::try_from(end.checked_sub(start)?).ok()?];
        mem.read_exact_at(&mut own, start).ok()?;
        Some(ProcTitle {
            mem,
            start,
            own,
            shell,
            shell_cmdline: fs::read(format!("/proc/{shell}/cmdline")).ok()?,
            pgrp: shell,
        })
    }

    /// Follow the pty's foreground group; with the shell there (or a name that does not fit)
    /// aish has its own name back. `false`: no program in the foreground yet.
    pub fn follow(&mut self, pgrp: i32) -> bool {
        if pgrp == self.pgrp {
            return pgrp != self.shell;
        }
        // a child that has not called exec yet still has the shell's command line
        let cmdline = fs::read(format!("/proc/{pgrp}/cmdline")).unwrap_or_default();
        let program = pgrp != self.shell && cmdline != self.shell_cmdline;
        let title = padded(name(&cmdline), self.own.len()).filter(|_| program);
        self.pgrp = if program { pgrp } else { self.shell };
        let _ = self
            .mem
            .write_all_at(title.as_deref().unwrap_or(&self.own), self.start);
        program
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(name(b"/usr/bin/vim\0a b\0"), b"vim");
        assert_eq!(name(b"-bash\0"), b"bash");
        assert_eq!(name(b""), b"");
        assert_eq!(padded(b"vim", 5).as_deref(), Some(&b"vim\0\0"[..]));
        assert_eq!(padded(b"vim", 3), None);
        assert_eq!(padded(b"", 3), None);
    }
}
