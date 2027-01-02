//! New Sessions in a lab: a dated project folder made by the user's own `lab`
//! command, which owns the naming, the collision rules and the Git setup.
use crate::state::App;
use crate::workers::Message;
use crate::workspace::{FolderPreview, Panel};
use anyhow::{bail, ensure, Context, Result};
use rune::TextEdit;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Homebrew ships an unrelated GitLab client called `lab`, so a matching name
/// isn't enough.
const SIGNATURE: &str = "ephemeral workspace manager";

/// Creates a lab without opening the selector. `dir` stands for the current
/// folder, so from the labs folder this matches the selector's "Create new".
const CREATE: [&str; 2] = ["worktree", "dir"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lab {
    exe: PathBuf,
    pub root: PathBuf,
}

impl Lab {
    fn find(home: &Path, shell: &str, lab_path: Option<&str>) -> Option<Self> {
        let setup = ShellSetup::read(home, shell);
        let exe = setup
            .exe
            .clone()
            .into_iter()
            .chain(
                which::which_in_all("lab", Some(search_path(home)?), home)
                    .into_iter()
                    .flatten(),
            )
            .find(|exe| is_lab(exe))?;
        Some(Self {
            exe,
            root: setup.root(home, lab_path),
        })
    }

    fn demo(home: &Path) -> Self {
        Self {
            exe: PathBuf::new(),
            root: home.join("code/labs"),
        }
    }

    /// `lab` prints a script for its shell wrapper to run. The script's last
    /// line of output is the folder it made.
    fn create(&self, name: &str) -> Result<String> {
        std::fs::create_dir_all(&self.root)?;
        let script = output(
            Command::new(&self.exe)
                .arg("--path")
                .arg(&self.root)
                .args(CREATE)
                .arg(name)
                .current_dir(&self.root),
        )?;
        let mut shell = Command::new("/bin/sh");
        if let Some(path) = dirs::home_dir().and_then(|home| search_path(&home)) {
            shell.env("PATH", path);
        }
        let printed = output(shell.arg("-c").arg(script).current_dir(&self.root))?;
        let folder = printed.lines().last().unwrap_or_default();
        ensure!(
            Path::new(folder).starts_with(&self.root) && Path::new(folder).is_dir(),
            "lab didn’t create a folder in {}",
            self.root.display()
        );
        Ok(folder.to_owned())
    }
}

/// What the snippet from `lab init` or `lab install` in the shell's startup
/// files says. Apps opened from Finder don't inherit any of it.
#[derive(Debug, Default, PartialEq, Eq)]
struct ShellSetup {
    exe: Option<PathBuf>,
    fixed_root: Option<PathBuf>,
    lab_path: Option<PathBuf>,
    fallback_root: Option<PathBuf>,
}

impl ShellSetup {
    fn read(home: &Path, shell: &str) -> Self {
        let files: &[&str] = match Path::new(shell).file_name().and_then(|name| name.to_str()) {
            Some("fish") => &[".config/fish/config.fish"],
            Some("bash") => &[".bash_profile", ".bashrc"],
            _ => &[".zshenv", ".zprofile", ".zshrc"],
        };
        let mut setup = Self::default();
        for file in files {
            if let Ok(text) = std::fs::read_to_string(home.join(file)) {
                text.lines().for_each(|line| setup.read_line(line, home));
            }
        }
        setup
    }

    fn read_line(&mut self, line: &str, home: &Path) {
        let without_substitution = line
            .replace("\"$(", " ")
            .replace(")\"", " ")
            .replace(['(', ')'], " ");
        let Some(words) = shlex::split(&without_substitution) else {
            return;
        };
        for (i, word) in words.iter().enumerate() {
            if let Some(path) = word.strip_prefix("LAB_PATH=") {
                self.lab_path = expand(path, home);
            }
            if Path::new(word).file_name().is_none_or(|name| name != "lab") {
                continue;
            }
            let root = match &words[i + 1..] {
                [exec, flag, root, ..] if exec == "exec" && flag == "--path" => root,
                [init, root, ..] if init == "init" => root,
                _ => continue,
            };
            self.exe = expand(word, home);
            match root
                .strip_prefix("${LAB_PATH:-")
                .and_then(|rest| rest.strip_suffix('}'))
            {
                Some(fallback) => self.fallback_root = expand(fallback, home),
                None => self.fixed_root = expand(root, home),
            }
        }
        if let [set, .., name, path] = words.as_slice() {
            if set == "set" && name == "LAB_PATH" {
                self.lab_path = expand(path, home);
            }
        }
    }

    fn root(self, home: &Path, lab_path: Option<&str>) -> PathBuf {
        self.fixed_root
            .or(self.lab_path)
            .or_else(|| expand(lab_path?, home))
            .or(self.fallback_root)
            .unwrap_or_else(|| home.join("src/labs"))
    }
}

fn expand(path: &str, home: &Path) -> Option<PathBuf> {
    let under_home = ["~/", "$HOME/", "${HOME}/"]
        .iter()
        .find_map(|prefix| path.strip_prefix(prefix));
    match under_home {
        Some(rest) => Some(home.join(rest)),
        None => Some(PathBuf::from(path)).filter(|path| path.is_absolute()),
    }
}

fn search_path(home: &Path) -> Option<std::ffi::OsString> {
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::env::split_paths(&inherited)
        .filter(|dir| dir.is_absolute())
        .chain([".cargo/bin", ".local/bin"].map(|dir| home.join(dir)))
        .chain(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    std::env::join_paths(dirs).ok()
}

fn is_lab(exe: &Path) -> bool {
    Command::new(exe)
        .arg("--help")
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|help| {
            [help.stdout, help.stderr]
                .iter()
                .any(|text| String::from_utf8_lossy(text).contains(SIGNATURE))
        })
}

fn output(command: &mut Command) -> Result<String> {
    let result = command
        .stdin(Stdio::null())
        .output()
        .context("Couldn’t run lab")?;
    if !result.status.success() {
        let detail = String::from_utf8_lossy(&result.stderr);
        match detail.trim() {
            "" => bail!("lab stopped with {}", result.status),
            detail => bail!("{detail}"),
        }
    }
    Ok(String::from_utf8(result.stdout)?)
}

/// `lab` reads a leading dash as an option, and a slash would nest the folder.
fn valid_name(name: &str) -> Result<&str> {
    let name = name.trim();
    ensure!(!name.is_empty(), "Name the lab first.");
    ensure!(
        !name.starts_with('-') && !name.contains(['/', '\\']),
        "Use a name without slashes or a leading dash."
    );
    Ok(name)
}

impl App {
    pub fn find_lab(&mut self) {
        if let Some(home) = &self.demo {
            self.lab = Some(Lab::demo(home.path()));
            return;
        }
        let out = self.workers.outbox();
        std::thread::spawn(move || {
            let shell = std::env::var("SHELL").unwrap_or_default();
            let lab_path = std::env::var("LAB_PATH").ok();
            let found =
                dirs::home_dir().and_then(|home| Lab::find(&home, &shell, lab_path.as_deref()));
            out.send(Message::Lab(found));
        });
    }

    pub fn found_lab(&mut self, found: Option<Lab>) -> bool {
        let changed = self.lab != found;
        self.lab = found;
        changed
    }

    pub fn name_lab(&mut self) {
        if let Some(Panel::New {
            path, lab, preview, ..
        }) = &mut self.panel
        {
            let mut name = TextEdit::new("");
            name.focused = true;
            path.focused = false;
            *lab = Some(Box::new(name));
            *preview = FolderPreview::Ready;
        }
    }

    pub fn use_folder(&mut self) {
        if let Some(Panel::New { path, lab, .. }) = &mut self.panel {
            *lab = None;
            path.focused = true;
            self.folder_changed();
        }
    }

    pub fn create_lab(&mut self) {
        let Some(Panel::New {
            path,
            harness,
            lab: Some(name),
            preview,
        }) = &mut self.panel
        else {
            return;
        };
        let checked = valid_name(&name.text).and_then(|name| {
            Ok((
                name.to_owned(),
                self.lab.clone().context("Install lab first.")?,
            ))
        });
        let (name, lab) = match checked {
            Ok(checked) => checked,
            Err(error) => {
                *preview = FolderPreview::Notice(error.to_string());
                return;
            }
        };
        let id = crate::native::id();
        self.panel = Some(Panel::CreatingLab {
            name: name.clone(),
            folder: path.text.clone(),
            harness: *harness,
            id,
        });
        if self.demo.is_some() {
            let folder = lab.root.join(name.replace(char::is_whitespace, "-"));
            let result = interlinked_host::workspace::project_folder(&folder, true)
                .map(|_| folder.display().to_string());
            self.lab_created(id, result);
            return;
        }
        let out = self.workers.outbox();
        std::thread::spawn(move || out.send(Message::LabCreated(id, lab.create(&name))));
    }

    pub fn lab_created(&mut self, token: u64, result: Result<String>) {
        let waiting = matches!(&self.panel, Some(Panel::CreatingLab { id, .. }) if *id == token);
        let Some(Panel::CreatingLab {
            name,
            folder,
            harness,
            ..
        }) = self.panel.take_if(|_| waiting)
        else {
            match result {
                Ok(folder) => self.toast("Lab created", Some(self.display_path(&folder)), false),
                Err(error) => self.toast("Couldn’t create the lab", Some(error.to_string()), true),
            }
            return;
        };
        match result {
            Ok(folder) => self.draft_in(folder, harness),
            Err(error) => {
                let mut name = TextEdit::new(name);
                name.focused = true;
                self.panel = Some(Panel::New {
                    path: TextEdit::new(folder),
                    harness,
                    lab: Some(Box::new(name)),
                    preview: FolderPreview::Notice(error.to_string()),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_history_lib::Harness;

    const HOME: &str = "/Users/sam";

    fn setup(config: &str) -> ShellSetup {
        let mut setup = ShellSetup::default();
        for line in config.lines() {
            setup.read_line(line, Path::new(HOME));
        }
        setup
    }

    fn root(config: &str, lab_path: Option<&str>) -> PathBuf {
        setup(config).root(Path::new(HOME), lab_path)
    }

    #[test]
    fn the_labs_folder_follows_every_way_lab_sets_up_a_shell() {
        let wrapper = |path: &str| {
            format!("lab() {{\n  out=$(/usr/bin/env '/opt/bin/lab' exec --path {path} \"$@\" 2>/dev/tty)\n}}")
        };
        for config in [
            wrapper("'/work/labs'"),
            "eval \"$(lab init /work/labs)\"".into(),
            "eval (lab init /work/labs | string collect)".into(),
            "function lab\n  set -l out (/usr/bin/env '/opt/bin/lab' exec --path '/work/labs' $argv 2>/dev/tty | string collect)\nend".into(),
            format!("export LAB_PATH=/work/labs\n{}", wrapper("\"${LAB_PATH:-/other}\"")),
            "set -gx LAB_PATH /work/labs".into(),
        ] {
            assert_eq!(root(&config, None), Path::new("/work/labs"), "{config}");
        }
        assert_eq!(
            setup(&wrapper("'/work/labs'")).exe.as_deref(),
            Some(Path::new("/opt/bin/lab"))
        );
        assert_eq!(
            root("eval \"$(lab init ~/code/labs)\"", Some("/ignored")),
            Path::new("/Users/sam/code/labs")
        );
        let fallback = wrapper("\"${LAB_PATH:-/other}\"");
        assert_eq!(root(&fallback, None), Path::new("/other"));
        assert_eq!(root(&fallback, Some("/env")), Path::new("/env"));
        assert_eq!(
            root("# eval \"$(lab init /old)\"\nalias collab=x", None),
            Path::new("/Users/sam/src/labs")
        );
    }

    #[test]
    fn names_lab_would_misread_are_refused() {
        assert_eq!(valid_name("  webhook replay ").unwrap(), "webhook replay");
        for name in ["", "  ", "--help", "a/b", "..\\up"] {
            assert!(valid_name(name).is_err(), "{name:?}");
        }
    }

    #[cfg(unix)]
    fn fake_lab(dir: &Path, help: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let exe = dir.join("lab");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --help ]; then echo '{help}' >&2; exit 0; fi\n{body}\n"
        );
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        exe
    }

    #[cfg(unix)]
    #[test]
    fn labs_are_made_by_the_configured_command_in_the_configured_folder() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let exe = fake_lab(
            home,
            "lab v0.1.0 - ephemeral workspace manager",
            r##"[ "$1 $3 $4" = "--path worktree dir" ] || exit 9
folder="$2/dated-$(printf %s "$5" | tr ' ' -)"
echo "# a comment"
echo "mkdir -p '$folder' && \\"
echo "  echo '$folder' && \\"
echo "  cd '$folder'""##,
        );
        std::fs::write(
            home.join(".zshrc"),
            format!(
                "out=$(/usr/bin/env '{}' exec --path '{}/my labs' \"$@\")",
                exe.display(),
                home.display()
            ),
        )
        .unwrap();
        let lab = Lab::find(home, "/bin/zsh", None).unwrap();
        assert_eq!(lab.exe, exe);
        let folder = lab.create("webhook replay").unwrap();
        assert_eq!(
            Path::new(&folder),
            home.join("my labs/dated-webhook-replay")
        );
        assert!(Path::new(&folder).is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn another_tool_called_lab_is_not_offered() {
        let temp = tempfile::tempdir().unwrap();
        let gitlab = fake_lab(temp.path(), "lab: A GitLab Command Line Interface", "");
        assert!(!is_lab(&gitlab));
        assert!(!is_lab(&temp.path().join("missing")));
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_or_silent_lab_reports_an_error() {
        let temp = tempfile::tempdir().unwrap();
        for (body, expected) in [
            ("echo 'disk is full' >&2; exit 1", "disk is full"),
            ("echo true", "didn’t create a folder"),
            ("echo 'echo /tmp'", "didn’t create a folder"),
        ] {
            let lab = Lab {
                exe: fake_lab(temp.path(), SIGNATURE, body),
                root: temp.path().join("labs"),
            };
            let error = lab.create("idea").unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    #[ignore = "Runs the installed lab command in a temporary folder"]
    fn the_installed_lab_creates_a_dated_repository() {
        let temp = tempfile::tempdir().unwrap();
        let shell = std::env::var("SHELL").unwrap();
        let installed = Lab::find(&dirs::home_dir().unwrap(), &shell, None).unwrap();
        println!(
            "{} in {}",
            installed.exe.display(),
            installed.root.display()
        );
        let lab = Lab {
            root: temp.path().join("labs"),
            ..installed
        };
        let [first, second] = [(); 2].map(|_| PathBuf::from(lab.create("it's an idea").unwrap()));
        assert!(first.join(".git").is_dir() && second.join(".git").is_dir());
        assert_ne!(first, second);
        let name = first.file_name().unwrap().to_str().unwrap();
        assert!(name.ends_with("-it's-an-idea"), "{name}");
    }

    fn naming(name: &str) -> App {
        let mut s = crate::demo_app(false);
        crate::scenes::open(&mut s, "Fix flaky webhook");
        s.open_new();
        s.name_lab();
        let Some(Panel::New {
            lab: Some(edit),
            harness,
            ..
        }) = &mut s.panel
        else {
            panic!("expected the lab name field");
        };
        **edit = TextEdit::new(name);
        *harness = Harness::Claude;
        s
    }

    #[test]
    fn creating_a_lab_opens_a_draft_in_its_folder() {
        let mut s = naming("webhook replay");
        let folder = s.lab.as_ref().unwrap().root.join("webhook-replay");
        s.start_new();
        let key = s.selected.clone().unwrap();
        assert!(s.panel.is_none());
        assert!(s.work.local(&key));
        assert_eq!(key.harness, Harness::Claude);
        assert!(folder.is_dir());
        assert_eq!(
            s.open.as_ref().unwrap().meta.path.as_deref(),
            folder.to_str()
        );
    }

    #[test]
    fn a_failed_lab_keeps_the_name_and_the_folder_to_return_to() {
        let mut s = naming("idea");
        let before = s.selected.clone();
        s.panel = Some(Panel::CreatingLab {
            name: "idea".into(),
            folder: "/work/api".into(),
            harness: Harness::Claude,
            id: 7,
        });
        s.lab_created(6, Err(anyhow::anyhow!("stale")));
        assert!(matches!(s.panel, Some(Panel::CreatingLab { .. })));
        s.lab_created(7, Err(anyhow::anyhow!("disk is full")));
        assert!(
            matches!(&s.panel, Some(Panel::New { lab: Some(name), preview: FolderPreview::Notice(message), harness: Harness::Claude, .. })
                if name.text == "idea" && name.focused && message == "disk is full")
        );
        s.use_folder();
        assert!(
            matches!(&s.panel, Some(Panel::New { lab: None, path, .. }) if path.text == "/work/api" && path.focused)
        );
        assert_eq!(s.selected, before);
    }

    #[test]
    fn a_lab_finished_after_closing_the_panel_opens_nothing() {
        let mut s = naming("idea");
        let before = s.selected.clone();
        s.panel = None;
        s.lab_created(7, Ok("/work/labs/idea".into()));
        assert_eq!(s.selected, before);
        assert!(s.panel.is_none());
    }

    #[test]
    fn an_invalid_name_stays_editable() {
        let mut s = naming("a/b");
        s.start_new();
        assert!(
            matches!(&s.panel, Some(Panel::New { lab: Some(name), preview: FolderPreview::Notice(_), .. }) if name.text == "a/b")
        );
    }
}
