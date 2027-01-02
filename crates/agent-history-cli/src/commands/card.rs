use std::io::Read;
use std::path::{Path, PathBuf};

use agent_history_lib::{
    profile_boards, AgentHistory, Board, BoardCard, BoardColumn, BoardStore, CardEdit, ColumnKind,
    NotesEdit, Settings,
};
use anyhow::{anyhow, bail, Context, Result};
use clap::{Args, Subcommand};

use crate::models::{BoardItem, BoardsOutput, CardItem, CardListOutput, CardOutput, ColumnItem};

/// Names the Card the calling agent works on, instead of an id.
const CURRENT: &str = "current";
const MIN_ID_PREFIX: usize = 4;

#[derive(Debug, Args)]
pub struct CardArgs {
    #[command(subcommand)]
    pub command: CardCommand,
}

#[derive(Debug, Subcommand)]
pub enum CardCommand {
    /// List cards, leaving out finished ones
    List {
        /// Only this board
        #[arg(short, long)]
        board: Option<String>,

        /// Only this column, e.g. backlog or "In Progress"
        #[arg(short, long)]
        column: Option<String>,

        /// Include cards in Done
        #[arg(short, long)]
        all: bool,
    },

    /// Show a card's notes, images, sessions and worktree
    Show {
        /// Card id or its first characters; "current" is the card this
        /// session or worktree belongs to
        #[arg(default_value = CURRENT)]
        card: String,
    },

    /// Add a card
    Add {
        title: String,

        /// Board name or id; not needed when there is only one
        #[arg(short, long)]
        board: Option<String>,

        /// Column to add it to [default: the backlog]
        #[arg(short, long)]
        column: Option<String>,

        /// Markdown notes; - reads them from standard input
        #[arg(short, long)]
        notes: Option<String>,

        /// Image file to put on the card; repeat for more
        #[arg(short, long = "image")]
        images: Vec<PathBuf>,
    },

    /// Change a card's title or notes
    #[command(group = clap::ArgGroup::new("change").required(true).multiple(true))]
    Edit {
        /// Card id, or "current"
        card: String,

        #[arg(short, long, group = "change")]
        title: Option<String>,

        /// Replace the notes; - reads them from standard input
        #[arg(short, long, group = "change")]
        notes: Option<String>,

        /// Add a paragraph after the notes; - reads it from standard input
        #[arg(short, long, group = "change", conflicts_with = "notes")]
        append: Option<String>,
    },

    /// Move a card to the top of another column or board
    #[command(group = clap::ArgGroup::new("target").required(true).multiple(true))]
    Move {
        /// Card id, or "current"
        card: String,

        /// Column name, e.g. review or "In Progress" [default: matching column or backlog when changing boards]
        #[arg(group = "target")]
        column: Option<String>,

        /// Move to another board (name or id)
        #[arg(short, long, group = "target")]
        board: Option<String>,
    },

    /// Put image files on a card (PNG, JPEG, GIF or WebP)
    Attach {
        /// Card id, or "current"
        card: String,

        #[arg(required = true)]
        images: Vec<PathBuf>,
    },

    /// Take an image off a card and delete the card's copy
    Detach {
        /// Card id, or "current"
        card: String,

        /// Image id from `ah card show`, or its first characters
        image: String,
    },

    /// Link a session to a card
    Link {
        /// Card id, or "current"
        card: String,

        /// Session ID
        session: String,

        /// Make it the session the card opens
        #[arg(long)]
        primary: bool,
    },

    /// Unlink a session from a card; the session itself stays
    Unlink {
        /// Card id, or "current"
        card: String,

        /// Session ID
        session: String,
    },
}

pub enum Output {
    List(CardListOutput),
    Card(Box<CardOutput>),
}

/// Who is asking, for "current".
pub struct Caller {
    sessions: Vec<String>,
    folder: Option<PathBuf>,
}

impl Caller {
    pub fn discover() -> Self {
        Self {
            sessions: ["CLAUDE_CODE_SESSION_ID", "CODEX_THREAD_ID"]
                .into_iter()
                .filter_map(|name| std::env::var(name).ok())
                .filter(|id| !id.is_empty())
                .collect(),
            folder: std::env::current_dir().ok(),
        }
    }
}

struct StoredBoard {
    profile: String,
    store: BoardStore,
    board: Board,
}

impl StoredBoard {
    fn column(&self, wanted: &str) -> Result<&BoardColumn> {
        let columns = &self.board.columns;
        let wanted = plain(wanted);
        columns
            .iter()
            .find(|c| plain(&c.name) == wanted)
            .or_else(|| {
                columns
                    .iter()
                    .find(|c| c.kind != ColumnKind::Custom && plain(c.kind.as_str()) == wanted)
            })
            .ok_or_else(|| {
                let names: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
                anyhow!("{} has the columns {}", self.board.name, names.join(", "))
            })
    }
}

fn plain(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn read_boards(history: &AgentHistory, settings: &Settings) -> Result<Vec<StoredBoard>> {
    let mut boards = Vec::new();
    for found in profile_boards(settings, history.data_dir()) {
        let loaded = found
            .store
            .load_all()
            .with_context(|| format!("Could not read {}", found.store.path().display()))?;
        boards.extend(loaded.into_iter().map(|board| StoredBoard {
            profile: found.profile.clone(),
            store: found.store.clone(),
            board,
        }));
    }
    Ok(boards)
}

fn find_board<'a>(boards: &'a [StoredBoard], wanted: Option<&str>) -> Result<&'a StoredBoard> {
    let names = || {
        let names: Vec<&str> = boards.iter().map(|b| b.board.name.as_str()).collect();
        names.join(", ")
    };
    let Some(wanted) = wanted else {
        return match boards {
            [] => bail!("There are no boards; create one in Interlinked first"),
            [only] => Ok(only),
            _ => bail!("Choose a board with --board: {}", names()),
        };
    };
    boards
        .iter()
        .find(|b| b.board.id == wanted || b.board.name.eq_ignore_ascii_case(wanted))
        .or_else(|| {
            boards
                .iter()
                .find(|b| plain(&b.board.name) == plain(wanted))
        })
        .ok_or_else(|| anyhow!("No board named {wanted}. Boards: {}", names()))
}

fn find_card<'a>(
    boards: &'a [StoredBoard],
    wanted: &str,
    caller: &Caller,
) -> Result<(&'a StoredBoard, &'a BoardCard)> {
    let cards = || {
        boards
            .iter()
            .flat_map(|b| b.board.cards.iter().map(move |card| (b, card)))
    };
    if wanted == CURRENT {
        return current_card(cards, caller);
    }
    if wanted.len() < MIN_ID_PREFIX {
        bail!("Give at least {MIN_ID_PREFIX} characters of the card id");
    }
    one_of(
        cards()
            .filter(|(_, card)| card.id.starts_with(&wanted.to_lowercase()))
            .collect(),
        || format!("No card with the id {wanted}; see `ah card list --all`"),
    )
}

fn current_card<'a, I>(
    cards: impl Fn() -> I,
    caller: &Caller,
) -> Result<(&'a StoredBoard, &'a BoardCard)>
where
    I: Iterator<Item = (&'a StoredBoard, &'a BoardCard)>,
{
    let by_session: Vec<_> = cards()
        .filter(|(_, card)| {
            card.sessions
                .iter()
                .any(|linked| caller.sessions.contains(&linked.session_id))
        })
        .collect();
    if !by_session.is_empty() {
        return one_of(by_session, String::new);
    }
    let folder = caller.folder.as_deref().map(real_path);
    let by_worktree = cards()
        .filter(|(_, card)| {
            let worktree = card.worktree_path.as_deref().map(Path::new).map(real_path);
            folder
                .as_ref()
                .zip(worktree)
                .is_some_and(|(folder, worktree)| folder.starts_with(worktree))
        })
        .collect();
    one_of(by_worktree, || {
        "This session and folder belong to no card; name one from `ah card list`".into()
    })
}

fn real_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

fn one_of<'a>(
    found: Vec<(&'a StoredBoard, &'a BoardCard)>,
    none: impl FnOnce() -> String,
) -> Result<(&'a StoredBoard, &'a BoardCard)> {
    match found.as_slice() {
        [] => Err(anyhow!(none())),
        [only] => Ok(*only),
        several => {
            let lines: Vec<String> = several
                .iter()
                .map(|(_, card)| format!("  {} {}", card.id, card.title))
                .collect();
            bail!("Several cards match; name one by id:\n{}", lines.join("\n"))
        }
    }
}

fn text_or_stdin(text: &str) -> Result<String> {
    if text != "-" {
        return Ok(text.to_owned());
    }
    let mut read = String::new();
    std::io::stdin().read_to_string(&mut read)?;
    Ok(read.trim_end().to_owned())
}

pub fn boards(history: &AgentHistory, settings: &Settings) -> Result<BoardsOutput> {
    let boards = read_boards(history, settings)?
        .into_iter()
        .map(|stored| BoardItem {
            columns: stored
                .board
                .columns
                .iter()
                .map(|column| ColumnItem {
                    name: column.name.clone(),
                    cards: stored.board.cards_in_column(&column.id).len(),
                })
                .collect(),
            id: stored.board.id,
            name: stored.board.name,
            profile: stored.profile,
            folders: stored.board.folders,
        })
        .collect();
    Ok(BoardsOutput { boards })
}

pub fn execute(
    history: &AgentHistory,
    settings: &Settings,
    args: &CardArgs,
    caller: &Caller,
    now_ms: i64,
) -> Result<Output> {
    let boards = read_boards(history, settings)?;
    let find = |card: &str| find_card(&boards, card, caller);
    let (action, store, card_id) = match &args.command {
        CardCommand::List { board, column, all } => {
            return list(&boards, board.as_deref(), column.as_deref(), *all).map(Output::List);
        }
        CardCommand::Show { card } => {
            let (stored, card) = find(card)?;
            return Ok(Output::Card(Box::new(card_output(None, stored, card))));
        }
        CardCommand::Add {
            title,
            board,
            column,
            notes,
            images,
        } => {
            let stored = find_board(&boards, board.as_deref())?;
            let column = match column {
                Some(column) => stored.column(column)?,
                None => stored
                    .board
                    .backlog_column()
                    .ok_or_else(|| anyhow!("{} has no columns", stored.board.name))?,
            };
            let notes = notes.as_deref().map(text_or_stdin).transpose()?;
            let card = stored.store.create_card(
                &stored.board.id,
                &column.id,
                title,
                notes.as_deref().unwrap_or_default(),
                None,
                true,
                now_ms,
            )?;
            attach(&stored.store, &card.id, images, now_ms)
                .with_context(|| format!("Added card {}, but not every image", card.id))?;
            ("Added", &stored.store, card.id)
        }
        CardCommand::Edit {
            card,
            title,
            notes,
            append,
        } => {
            let (stored, card) = find(card)?;
            let notes = match (notes, append) {
                (Some(text), _) => Some(NotesEdit::Replace(text_or_stdin(text)?)),
                (None, Some(text)) => Some(NotesEdit::Append(text_or_stdin(text)?)),
                (None, None) => None,
            };
            let edit = CardEdit {
                title: title.clone(),
                notes,
            };
            stored.store.edit_card(&card.id, edit, now_ms)?;
            ("Edited", &stored.store, card.id.clone())
        }
        CardCommand::Move {
            card,
            column,
            board,
        } => {
            let (stored, card) = find(card)?;
            let target = match board.as_deref() {
                Some(name) => find_board(&boards, Some(name))?,
                None => stored,
            };
            if target.store.path() != stored.store.path() {
                bail!("Cannot move a card to a board in another profile");
            }
            let dest_col = match column.as_deref() {
                Some(col) => target.column(col)?,
                None => stored
                    .board
                    .columns
                    .iter()
                    .find(|c| c.id == card.column_id)
                    .and_then(|src| target.board.matching_column(src))
                    .or_else(|| target.board.backlog_column())
                    .ok_or_else(|| anyhow!("{} has no columns", target.board.name))?,
            };
            if dest_col.id != card.column_id || target.board.id != stored.board.id {
                stored.store.move_card(&card.id, &dest_col.id, 0, now_ms)?;
            }
            ("Moved", &stored.store, card.id.clone())
        }
        CardCommand::Attach { card, images } => {
            let (stored, card) = find(card)?;
            attach(&stored.store, &card.id, images, now_ms)?;
            ("Attached images to", &stored.store, card.id.clone())
        }
        CardCommand::Detach { card, image } => {
            let (stored, card) = find(card)?;
            let found: Vec<_> = card
                .images
                .iter()
                .filter(|i| image.len() >= MIN_ID_PREFIX && i.id.starts_with(image.as_str()))
                .collect();
            let [image] = found.as_slice() else {
                bail!("No single image {image} on this card; see `ah card show`");
            };
            stored
                .store
                .remove_card_image(&card.id, &image.id, now_ms)?;
            ("Removed an image from", &stored.store, card.id.clone())
        }
        CardCommand::Link {
            card,
            session,
            primary,
        } => {
            let (stored, card) = find(card)?;
            let meta = super::find_session(history, session)?;
            stored
                .store
                .attach_session(&card.id, meta.harness, &meta.id, *primary, now_ms)?;
            ("Linked a session to", &stored.store, card.id.clone())
        }
        CardCommand::Unlink { card, session } => {
            let (stored, card) = find(card)?;
            let linked = card
                .sessions
                .iter()
                .find(|s| &s.session_id == session)
                .ok_or_else(|| anyhow!("Session {session} is not linked to this card"))?;
            stored
                .store
                .detach_session(&card.id, linked.harness, session, now_ms)?;
            ("Unlinked a session from", &stored.store, card.id.clone())
        }
    };
    let changed = store.load_all()?;
    let (stored, card) = boards
        .iter()
        .filter(|b| b.store.path() == store.path())
        .find_map(|b| {
            let board = changed.iter().find(|c| c.id == b.board.id)?;
            let card = board.cards.iter().find(|c| c.id == card_id)?;
            Some((
                StoredBoard {
                    profile: b.profile.clone(),
                    store: b.store.clone(),
                    board: board.clone(),
                },
                card,
            ))
        })
        .ok_or_else(|| anyhow!("The card was removed while it was being changed"))?;
    Ok(Output::Card(Box::new(card_output(
        Some(action),
        &stored,
        card,
    ))))
}

fn attach(store: &BoardStore, card_id: &str, images: &[PathBuf], now_ms: i64) -> Result<()> {
    for image in images {
        store
            .add_card_image_file(card_id, image, now_ms)
            .with_context(|| format!("Could not attach {}", image.display()))?;
    }
    Ok(())
}

fn list(
    boards: &[StoredBoard],
    board: Option<&str>,
    column: Option<&str>,
    all: bool,
) -> Result<CardListOutput> {
    let chosen: Vec<&StoredBoard> = match board {
        Some(board) => vec![find_board(boards, Some(board))?],
        None => boards.iter().collect(),
    };
    if let (Some(name), Some(first)) = (column, chosen.first()) {
        if !chosen.iter().any(|b| b.column(name).is_ok()) {
            first.column(name)?;
        }
    }
    let mut cards = Vec::new();
    let mut finished = 0;
    for stored in chosen {
        let only = column.map(|name| stored.column(name).ok().map(|c| &c.id));
        for column in &stored.board.columns {
            if only.is_some_and(|only| only != Some(&column.id)) {
                continue;
            }
            let in_column = stored.board.cards_in_column(&column.id);
            if column.kind == ColumnKind::Done && !all && only.is_none() {
                finished += in_column.len();
                continue;
            }
            cards.extend(in_column.into_iter().map(|card| card_item(stored, card)));
        }
    }
    Ok(CardListOutput { cards, finished })
}

fn card_item(stored: &StoredBoard, card: &BoardCard) -> CardItem {
    CardItem {
        id: card.id.clone(),
        title: card.title.clone(),
        board: stored.board.name.clone(),
        column: stored
            .board
            .columns
            .iter()
            .find(|c| c.id == card.column_id)
            .map(|c| c.name.clone())
            .unwrap_or_default(),
        has_notes: !card.notes.trim().is_empty(),
        images: card.images.len(),
        sessions: card.sessions.len(),
        updated_at: card.updated_ms,
    }
}

fn card_output(action: Option<&str>, stored: &StoredBoard, card: &BoardCard) -> CardOutput {
    CardOutput {
        action: action.map(str::to_owned),
        card: card_item(stored, card),
        columns: stored
            .board
            .columns
            .iter()
            .map(|c| c.name.clone())
            .collect(),
        folder: stored.board.effective_folder(card).map(str::to_owned),
        notes: card.notes.clone(),
        images: card.images.clone(),
        issue: card.issue.clone(),
        sessions: card.sessions.clone(),
        worktree_path: card.worktree_path.clone(),
        worktree_branch: card.worktree_branch.clone(),
    }
}

#[cfg(test)]
mod tests {
    use agent_history_lib::fixtures::build_fixture_home;
    use agent_history_lib::{BoardConfig, Harness, JiraIssue, BOARDS_FILE};
    use clap::Parser;

    use super::*;
    use crate::output::Formattable;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        command: CardCommand,
    }

    struct Fixture {
        home: tempfile::TempDir,
        history: AgentHistory,
        settings: Settings,
        store: BoardStore,
        caller: Caller,
    }

    impl Fixture {
        fn new(boards: &[&str]) -> Self {
            let home = tempfile::tempdir().unwrap();
            let roots = build_fixture_home(home.path(), 1_700_000_000_000).unwrap();
            let store = BoardStore::at(roots.data_dir.join(BOARDS_FILE));
            for name in boards {
                let config = BoardConfig {
                    name: name.to_string(),
                    ..Default::default()
                };
                store.create_board(config, 1).unwrap();
            }
            Self {
                settings: Settings::at(home.path().join("config.json")),
                history: AgentHistory::with_roots(roots),
                store,
                caller: Caller {
                    sessions: Vec::new(),
                    folder: None,
                },
                home,
            }
        }

        fn run(&self, words: &[&str]) -> Result<Output> {
            let line = Line::try_parse_from(["card"].iter().chain(words))?;
            let args = CardArgs {
                command: line.command,
            };
            execute(&self.history, &self.settings, &args, &self.caller, 5)
        }

        fn card(&self, words: &[&str]) -> CardOutput {
            match self.run(words).unwrap() {
                Output::Card(card) => *card,
                Output::List(_) => panic!("expected a card"),
            }
        }

        fn titles(&self, words: &[&str]) -> Vec<String> {
            match self.run(words).unwrap() {
                Output::List(list) => list.cards.into_iter().map(|c| c.title).collect(),
                Output::Card(_) => panic!("expected a list"),
            }
        }
    }

    #[test]
    fn an_agent_can_add_read_annotate_and_move_a_card() {
        let f = Fixture::new(&["Interlinked"]);
        let image = f.home.path().join("mock.png");
        std::fs::write(&image, PNG).unwrap();
        let added = f.card(&[
            "add",
            "Paste images",
            "--notes",
            "Into the drawer",
            "--image",
            image.to_str().unwrap(),
        ]);
        assert_eq!(added.card.column, "Backlog");
        assert_eq!(std::fs::read(&added.images[0].path).unwrap(), PNG);

        let id = &added.card.id[..8];
        f.card(&["edit", id, "--append", "Done in the CLI too"]);
        assert_eq!(
            f.card(&["move", id, "in-progress"]).card.column,
            "In Progress"
        );
        let shown = f.card(&["show", id]);
        assert_eq!(shown.notes, "Into the drawer\n\nDone in the CLI too");

        let without = f.card(&["detach", id, &shown.images[0].id[..8]]);
        assert!(without.images.is_empty());
        assert!(f.run(&["move", id, "nowhere"]).is_err());
        assert!(f.run(&["move", id]).is_err());
        assert!(f.run(&["edit", id]).is_err());
        assert!(f.run(&["show", "zz"]).is_err());
    }

    #[test]
    fn a_card_can_be_moved_to_another_board() {
        let f = Fixture::new(&["Interlinked", "First Term"]);
        let added = f.card(&[
            "add",
            "Cross-board card",
            "-b",
            "Interlinked",
            "-c",
            "in-progress",
        ]);
        let id = &added.card.id[..8];

        // Moving to another board without a column keeps the matching column.
        let moved = f.card(&["move", id, "-b", "First Term"]);
        assert_eq!(moved.card.board, "First Term");
        assert_eq!(moved.card.column, "In Progress");
        assert!(f.titles(&["list", "-b", "Interlinked"]).is_empty());
        assert_eq!(
            f.titles(&["list", "-b", "First Term"]),
            ["Cross-board card"]
        );

        // Moving with both board and column lands in the requested column.
        let moved_back = f.card(&["move", id, "review", "-b", "Interlinked"]);
        assert_eq!(moved_back.card.board, "Interlinked");
        assert_eq!(moved_back.card.column, "Review");
    }

    #[test]
    fn lists_narrow_by_board_and_column_and_hide_finished_cards() {
        let f = Fixture::new(&["Interlinked", "First Term"]);
        assert!(f.run(&["add", "Where?"]).is_err());
        f.card(&["add", "Idea", "--board", "interlinked"]);
        f.card(&["add", "Shipped", "-b", "interlinked", "-c", "done"]);
        f.card(&["add", "Deck", "-b", "first-term"]);

        assert_eq!(f.titles(&["list"]), ["Idea", "Deck"]);
        assert_eq!(f.titles(&["list", "--all"]), ["Idea", "Shipped", "Deck"]);
        assert_eq!(f.titles(&["list", "-c", "done"]), ["Shipped"]);
        assert_eq!(f.titles(&["list", "-b", "First Term"]), ["Deck"]);
        assert!(f.run(&["list", "-c", "nowhere"]).is_err());
    }

    #[test]
    fn current_is_the_card_of_the_calling_session_or_worktree() {
        let mut f = Fixture::new(&["Interlinked"]);
        let by_session = f.card(&["add", "By session"]).card.id;
        let by_folder = f.card(&["add", "By folder"]).card.id;
        assert!(f.run(&["show"]).is_err());

        let worktree = f.home.path().join("worktree");
        std::fs::create_dir_all(worktree.join("src")).unwrap();
        f.store
            .set_card_worktree(&by_folder, Some("w"), worktree.to_str(), Some("b"), 2)
            .unwrap();
        f.caller.folder = Some(worktree.join("src"));
        assert_eq!(f.card(&["show"]).card.id, by_folder);

        f.store
            .attach_session(&by_session, Harness::Claude, "session-1", true, 2)
            .unwrap();
        f.caller.sessions = vec!["session-1".into()];
        assert_eq!(f.card(&["move", "current", "review"]).card.id, by_session);
    }

    #[test]
    fn an_imported_card_shows_its_jira_issue() {
        let f = Fixture::new(&["Interlinked"]);
        let board = f.store.load_all().unwrap().remove(0);
        let url = "https://team.atlassian.net/browse/API-142";
        let issue = JiraIssue {
            key: "API-142".into(),
            url: url.into(),
        };
        let card = f
            .store
            .import_issue(
                &board.id,
                &board.columns[0].id,
                "API-142 Retry",
                "",
                issue,
                2,
            )
            .unwrap()
            .unwrap();
        let shown = f.card(&["show", &card.id]);
        assert!(shown
            .format_markdown()
            .unwrap()
            .contains(&format!("- **Jira:** [API-142]({url})")));
        assert_eq!(serde_json::to_value(&shown).unwrap()["jira"]["url"], url);
    }

    #[test]
    fn sessions_are_linked_by_id_from_any_harness() {
        let f = Fixture::new(&["Interlinked"]);
        let session = f.history.list_sessions(None)[0].clone();
        let id = f.card(&["add", "Linked"]).card.id;
        let linked = f.card(&["link", &id, &session.id]);
        assert_eq!(linked.sessions[0].harness, session.harness);
        assert!(f.run(&["link", &id, "no-such-session"]).is_err());
        assert!(f.card(&["unlink", &id, &session.id]).sessions.is_empty());
    }
}
