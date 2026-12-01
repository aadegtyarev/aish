//! The help of the `aish` command: one table feeds the list (`aish help`,
//! `aish --help`), a command's own help (`aish help ssh`, `aish ssh --help`),
//! the usage errors and the completion hints.

use super::cmd::Ln;

/// Where a command works.
#[derive(Debug, PartialEq)]
enum In {
    /// In a session and as `aish <command>` in any shell.
    Both,
    /// Only in a session.
    Session,
    /// The aish program itself; a session passes the line on to bash.
    Program,
}

type Rows = &'static [(&'static str, &'static str)];

#[derive(Debug, PartialEq)]
pub struct Topic {
    pub name: &'static str,
    args: &'static str,
    /// Also the completion hint: short.
    pub desc: &'static str,
    scope: In,
    text: &'static str,
    /// Arguments and options.
    opts: Rows,
    examples: Rows,
}

const SAVE: (&str, &str) = (
    "--save",
    "also write it to the config (without it: this session only)",
);

const MODEL: (&str, &str) = (
    "<model>",
    "an alias, or provider/alias if several providers have it; aish models lists them",
);

const MODEL_TEXT: &str = "The model becomes the role's first one and is saved to the config; the others stay as fallbacks.";

const TOPICS: &[Topic] = &[
    Topic {
        name: "status",
        args: "",
        desc: "model status and answer time",
        scope: In::Both,
        text: "The model of each role (chat, complete), its answer time, its fallbacks; then the suggestions switch and the loaded skills.",
        opts: &[],
        examples: &[],
    },
    Topic {
        name: "model",
        args: "[role] <model>",
        desc: "switch a role's model and save",
        scope: In::Both,
        text: MODEL_TEXT,
        opts: &[
            ("chat", "role: questions and the agent (the default)"),
            ("complete", "role: suggestions while you type"),
            MODEL,
        ],
        examples: &[
            ("aish model ds", "chat with ds"),
            ("aish model complete mellum", "suggestions by mellum"),
        ],
    },
    Topic {
        name: "chat",
        args: "<model>",
        desc: "switch the chat model",
        scope: In::Session,
        text: MODEL_TEXT,
        opts: &[MODEL],
        examples: &[],
    },
    Topic {
        name: "complete",
        args: "<model>",
        desc: "switch the suggestion model",
        scope: In::Session,
        text: MODEL_TEXT,
        opts: &[MODEL],
        examples: &[],
    },
    Topic {
        name: "models",
        args: "",
        desc: "list models",
        scope: In::Both,
        text: "Models by provider: alias, id and the roles that use it (chat·2 is chat's second choice).",
        opts: &[],
        examples: &[],
    },
    Topic {
        name: "profile",
        args: "[name]",
        desc: "list profiles, or switch",
        scope: In::Both,
        text: "A profile is a named set of roles (profiles: in the config). Switching is saved; aish model then edits the active profile.",
        opts: &[("name", "the profile to switch to; without it: the list, * is the active one")],
        examples: &[],
    },
    Topic {
        name: "run",
        args: "[ask|judge|off] [--save]",
        desc: "may the model run commands",
        scope: In::Session,
        text: "Without arguments: the current mode. Read-only commands run by themselves in every mode.",
        opts: &[
            ("ask", "you approve each command (the default)"),
            ("judge", "a separate model decides; risky commands still ask you"),
            ("off", "the command goes into your input line, you run it"),
            SAVE,
        ],
        examples: &[("aish run judge --save", "judge from now on")],
    },
    Topic {
        name: "coach",
        args: "[on|fix|off] [--save]",
        desc: "language coach",
        scope: In::Session,
        text: "Without arguments: the current mode. For practising the reply language (language: in the config).",
        opts: &[
            ("fix", "with each question: a corrected version, or that it is correct"),
            ("on", "the same, and complete the question while you type"),
            ("off", "no coach (the default)"),
            SAVE,
        ],
        examples: &[],
    },
    Topic {
        name: "tools",
        args: "[name on|off] [--save]",
        desc: "switch the model's tools",
        scope: In::Session,
        text: "Without arguments: the tools and their state. A tool that is off is not offered to the model.",
        opts: &[
            ("run", "run commands, read-only ones included"),
            ("files", "read files"),
            ("web", "search the web and read pages"),
            SAVE,
        ],
        examples: &[("aish tools web off", "no web in this session")],
    },
    Topic {
        name: "find",
        args: "<text>",
        desc: "search commands and output",
        scope: In::Session,
        text: "Searches this session's commands and their output, the newest first.",
        opts: &[],
        examples: &[("aish find no such file", "the words are one text")],
    },
    Topic {
        name: "on",
        args: "",
        desc: "turn suggestions on",
        scope: In::Session,
        text: "Model suggestions while you type, for this session.",
        opts: &[],
        examples: &[],
    },
    Topic {
        name: "off",
        args: "",
        desc: "turn suggestions off",
        scope: In::Session,
        text: "No model suggestions while you type, for this session.",
        opts: &[],
        examples: &[],
    },
    Topic {
        name: "config",
        args: "",
        desc: "open the config",
        scope: In::Both,
        text: "Opens it in $EDITOR (vi if unset). In a session the editor command is put in the input line; outside, without a terminal, the path is printed.",
        opts: &[],
        examples: &[],
    },
    Topic {
        name: "memory",
        args: "",
        desc: "edit the model's memory",
        scope: In::Session,
        text: "Puts the editor command for memory.md in the input line.",
        opts: &[],
        examples: &[],
    },
    Topic {
        name: "skills",
        args: "[name]",
        desc: "list skills, edit one",
        scope: In::Session,
        text: "The list shows sizes, broken limits (✗) and loaded skills (◆).",
        opts: &[("name", "the skill to edit, made if missing: a-z, 0-9, -, up to 32 characters")],
        examples: &[],
    },
    Topic {
        name: "init",
        args: "[ssh] [--remove] [--yes]",
        desc: "set up launch and models",
        scope: In::Both,
        text: "Asks how aish should start (~/.bashrc, tmux) and makes a config from the models it finds. In a session the command is put in the input line.",
        opts: &[
            ("ssh", "only ask whether ssh means aish ssh in aish's shells"),
            ("--remove", "remove aish from ~/.bashrc and tmux"),
            ("--yes", "no questions, take the defaults"),
        ],
        examples: &[],
    },
    Topic {
        name: "update",
        args: "[--check]",
        desc: "install the latest release",
        scope: In::Program,
        text: "For a tarball install; a package is updated with apt.",
        opts: &[("--check", "only look, install nothing")],
        examples: &[],
    },
    Topic {
        name: "ssh",
        args: "[options] host",
        desc: "ssh with aish on the server",
        scope: In::Program,
        text: "Logs in with your own ssh and starts aish there; nothing has to be installed on the server (Linux, bash 4.4+). If the server has its own aish with a config, its models are used; otherwise this machine's, and the API keys stay here. With this machine's models, memory.md and skills are synced, aish put sends files both ways, and on exit aish removes itself from the server (see --keep). With a remote command or no terminal it is plain ssh.",
        opts: &[
            ("--local", "this machine's models even if the server has its own aish"),
            ("--keep", "leave aish's binary on this host on exit, from now on (adds it to ssh: keep)"),
            ("--install", "install or update aish on the server (~/.local/bin) and run its aish init"),
            ("ssh options", "any of ssh's own: -p port, -i key, -J jump, -A, -L, -o ...; see man ssh"),
            ("host", "[user@]host or a Host from ~/.ssh/config; options go before it"),
            ("config ssh:", "local: [hosts] = always --local; memory: off = memory.md stays here; clean: off = the binary stays on every server; keep: [hosts] = only there; alias: on = ssh means aish ssh"),
        ],
        examples: &[
            ("aish ssh nas", "log in"),
            ("aish ssh -p 2222 me@nas", "with ssh options"),
            ("aish ssh --local nas", "with this machine's models"),
            ("aish ssh --install nas", "leave aish on the server"),
        ],
    },
    Topic {
        name: "put",
        args: "FILE... [host:[dir]]",
        desc: "send files to the laptop or to a server",
        scope: In::Program,
        text: "Without host: run it on the server, in an aish ssh session with the laptop's models; the files go to <Downloads>/aish/<host>/ on the laptop, nothing is overwritten (a taken name gets (1)). With host: run it on the laptop; scp copies to the server, over the connection of an open aish ssh to that host if there is one, and overwrites files of the same name.",
        opts: &[
            ("FILE", "to the laptop: regular files, up to 512 MiB each; to a server: also directories"),
            ("host:[dir]", "the server, as in scp; without dir: the home directory there"),
        ],
        examples: &[
            ("aish put app.log *.csv", "from the server to the laptop"),
            ("aish put app.conf nas:", "from the laptop to nas"),
            ("aish put site me@nas:/srv/www", "a directory, into /srv/www"),
        ],
    },
    Topic {
        name: "help",
        args: "[command]",
        desc: "this help, or one command's options",
        scope: In::Both,
        text: "aish <command> --help is the same.",
        opts: &[],
        examples: &[("aish help ssh", "how to use aish ssh")],
    },
];

pub fn topic(name: &str) -> Option<&'static Topic> {
    TOPICS.iter().find(|t| t.name == name)
}

pub fn names() -> impl Iterator<Item = &'static str> {
    TOPICS.iter().map(|t| t.name)
}

pub fn topics() -> impl Iterator<Item = &'static Topic> {
    TOPICS.iter()
}

/// The commands a session handles itself.
pub fn session_names() -> impl Iterator<Item = &'static str> {
    TOPICS
        .iter()
        .filter(|t| t.scope != In::Program)
        .map(|t| t.name)
}

/// A command bash runs, not the session.
pub fn is_program(name: &str) -> bool {
    topic(name).is_some_and(|t| t.scope == In::Program)
}

pub fn is_flag(s: &str) -> bool {
    matches!(s, "-h" | "--help")
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

/// `head text`, the text dim and wrapped; under a head it is indented.
fn wrapped(head: &str, text: &str, w: usize) -> Vec<Ln> {
    let indent = if head.is_empty() { "" } else { "  " };
    let mut rows = vec![Ln(head.into(), String::new())];
    let mut used = chars(head);
    for word in text.split_whitespace() {
        if used > 0 && used + 1 + chars(word) > w {
            rows.push(Ln::dim(indent));
            used = indent.len();
        } else if used > 0 {
            rows.last_mut().unwrap().1.push(' ');
            used += 1;
        }
        rows.last_mut().unwrap().1.push_str(word);
        used += chars(word);
    }
    rows
}

/// `head — description`.
fn help_rows(head: &str, desc: &str, w: usize) -> Vec<Ln> {
    wrapped(head, &format!("— {desc}"), w)
}

impl Topic {
    /// The command with its arguments.
    fn form(&self) -> String {
        format!("{} {}", self.name, self.args).trim_end().to_owned()
    }

    pub fn lines(&self, w: usize) -> Vec<Ln> {
        let mut v = wrapped("usage:", &format!("aish {}", self.form()), w);
        let (first, rest) = self.desc.split_at(1);
        let desc = format!("{}{rest}.", first.to_uppercase());
        v.extend(wrapped("", &desc, w));
        v.extend(wrapped("", self.text, w));
        if self.scope == In::Session {
            v.extend(wrapped("", "Works only in an aish session.", w));
        }
        for (title, rows) in [("arguments:", self.opts), ("examples:", self.examples)] {
            if !rows.is_empty() {
                v.extend([Ln::default(), Ln::dim(title)]);
                v.extend(rows.iter().flat_map(|(h, d)| help_rows(h, d, w)));
            }
        }
        v
    }
}

/// A command's help as plain text, for outside a session (80 columns).
pub fn text(name: &str) -> String {
    let lines = topic(name).map(|t| t.lines(80)).unwrap_or_default();
    let rows: Vec<String> = lines.iter().map(|l| format!("{}{}", l.0, l.1)).collect();
    rows.join("\n")
}

/// `aish --help`.
pub fn program() -> String {
    let mut s = format!(
        "aish {}: bash with a line editor and LLM help\n\n  {:<33} start the shell\n",
        env!("CARGO_PKG_VERSION"),
        "aish"
    );
    for t in TOPICS.iter().filter(|t| t.scope != In::Session) {
        s.push_str(&format!("  aish {:<28} {}\n", t.form(), t.desc));
    }
    s + "\naish <command> --help: its options. Other arguments go to bash.\nMore commands work in a session: aish help lists all."
}

pub fn help_lines(w: usize, prefix: char) -> Vec<Ln> {
    let mut v = vec![Ln::dim("aish + command:")];
    for t in TOPICS {
        v.extend(help_rows(&t.form(), t.desc, w));
    }
    v.push(Ln::dim("at the prompt:"));
    v.extend(form_lines(w, prefix));
    v
}

/// The prefix forms (`?h`), fitted to the width like the rest of the help.
pub fn form_lines(w: usize, prefix: char) -> Vec<Ln> {
    super::prefix::forms(prefix)
        .iter()
        .flat_map(|(h, d)| help_rows(h, d, w))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_fit(lines: &[Ln]) {
        for l in lines {
            assert!(chars(&l.0) + chars(&l.1) <= 33, "{l:?}");
        }
    }

    #[test]
    fn help_fits_narrow_width() {
        all_fit(&help_lines(33, '?'));
        for t in TOPICS {
            all_fit(&t.lines(33));
        }
        let all: String = help_lines(80, ',')
            .iter()
            .map(|l| format!("{}{}\n", l.0, l.1))
            .collect();
        assert!(all.contains(",c") && all.contains(", text") && !all.contains("?c"));
    }

    #[test]
    fn help_is_in_english() {
        let mut all = format!("{}{:?}", program(), help_lines(80, '?'));
        all.extend(names().map(text));
        let foreign = all.chars().find(|c| c.is_alphabetic() && !c.is_ascii());
        assert_eq!(foreign, None);
    }

    #[test]
    fn every_argument_is_explained() {
        for t in TOPICS {
            for a in t.args.split(['[', ']', '|', ' ']) {
                let flag = a.starts_with("--");
                assert!(!flag || t.opts.iter().any(|o| o.0 == a), "{} {a}", t.name);
            }
        }
        let s = text("ssh");
        assert!(s.starts_with("usage: aish ssh [options] host\n"), "{s}");
        assert!(s.contains("--local — ") && s.contains("--install — "));
        assert!(program().lines().all(|l| chars(l) <= 80));
    }
}
