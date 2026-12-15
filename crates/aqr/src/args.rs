//! The command line parsed ([`Args`]): the options, the inputs, and the lists of files given.

use super::*;

pub(crate) struct Args {
    /// What the command does, with the options that belong to it ([`Mode`]).
    pub(crate) mode: Mode,
    pub(crate) output: Option<PathBuf>,
    /// Decompressing, a single entry at the top beside the archive, else a directory of its name.
    pub(crate) auto_dir: bool,
    /// `--into DIR`: decompressing, the entries at the top of every archive into `DIR` as it
    /// is, beside what is there (of `-C`'s directory where relative).
    pub(crate) into: Option<PathBuf>,
    /// `--base PATH` or `--base-archive FILE`: the base an overlay archive is applied to (of
    /// `-C`'s directory where relative).
    pub(crate) base: Option<BaseGiven>,
    /// `-S SIZE!`: the archive made volumes of `SIZE` bytes at most ([`volume`]).
    pub(crate) volume: Option<u64>,
    pub(crate) force: bool,
    /// `--rm`: the inputs removed once their archive is made, or an archive once extracted.
    pub(crate) rm: bool,
    /// `--run-before CMD`, `--run-after CMD`: commands run before and after each archive is
    /// written ([`crate::hooks`]).
    pub(crate) run_before: Vec<String>,
    pub(crate) run_after: Vec<String>,
    /// `--atomic`: compressing, an archive made whole or not at all, rather than committed as it
    /// is written ([`stop`]).
    pub(crate) atomic: bool,
    /// `-B SIZE` given: the batches of that size, not fitted to the files ([`crate::compress::fitted_batch`]).
    pub(crate) batch_given: bool,
    /// `-j LABEL`: compressing, the state the archive is left in named as a journal point
    /// ([`journal`]), the label as given (`opt.journal` has it with its placeholders filled in).
    pub(crate) journal: Option<String>,
    /// The options given that change how the files are compressed (`-l`, `-S`, ...): not for an
    /// Aqueous archive converted, which is not compressed again.
    pub(crate) recompressing: Vec<&'static str>,
    /// `-L`: compressing, the links found (and given) followed, archived as what they lead to.
    pub(crate) dereference: bool,
    /// What is not commonly kept of the metadata kept too ([`meta`]).
    pub(crate) preserve: bool,
    /// `--mark WHEN`: how the files are marked as come from elsewhere ([`meta::Marks`]).
    pub(crate) mark: Option<meta::Marks>,
    pub(crate) quiet: bool,
    /// Logging each file archived.
    pub(crate) verbose: bool,
    pub(crate) opt: Options,
    /// Compressing, the paths found (in the directory of `-C` before each); decompressing, the
    /// archives, then the paths of one selected.
    pub(crate) inputs: Vec<PathBuf>,
    /// Compressing, by input, the path as given (from the directory of `-C` before it), which
    /// it is archived by.
    pub(crate) given: Vec<PathBuf>,
    /// Decompressing, the directory of `-C` (empty: the current one), where what is extracted
    /// goes.
    pub(crate) dir: PathBuf,
    /// Compressing, by input, the path in the archive that `--rename` gives it.
    pub(crate) renames: Vec<Option<PathBuf>>,
    /// What `--stats` asked for.
    pub(crate) stats: Option<&'static stats::Stats>,
    /// Driven by a frontend ([`ipc`]): of the command line, its requests served (no inputs); of
    /// a run's arguments, the work told it.
    pub(crate) ipc: bool,
    /// Listing as JSON (`--json`).
    pub(crate) json: bool,
    /// Compressing, into archives of this format (`--format`, or `-o`'s name).
    pub(crate) format: Pack,
    /// `-l` as given (read as the format's level: [`Args::format`]'s, or Aqueous's).
    level: Option<String>,
    /// `-P`: compressing, the archives encrypted with a passphrase asked for; decompressing,
    /// the passphrase asked for before the archives need it ([`pass`]).
    pub(crate) passphrase: bool,
    /// Compressing, what is left out of the inputs (`-x`).
    pub(crate) exclude: Exclude,
    /// Compressing, the files of attributes given (`--attributes`, docs/hints-design.md).
    pub(crate) attributes: Vec<PathBuf>,
    /// `--passphrase-from`: where `-P`'s passphrase is taken (implying it); of `--convert`, where
    /// the input's and `-P`'s are, as many as are needed (not implying `-P`).
    pub(crate) pass_from: Vec<pass::Source>,
    /// `--each`: decompressing or listing, every input an archive.
    each: bool,
    /// Decompressing (or listing) some paths of the archive: each path (names as the tree has them), and
    /// where it goes where `--rename` tells.
    pub(crate) select: Option<extract::Selection>,
    /// Decompressing, how names are written (`-E`, `--normalize`, `--bad-names`).
    pub(crate) names: names::Opts,
    /// Decompressing, which links are made (`--links`).
    pub(crate) links: extract::Links,
    /// The input is standard input (`-`, alone).
    pub(crate) stdin: bool,
    /// The output is standard output (`-o -`; or by default, of standard input): compressing,
    /// the archive; decompressing, the file of an archive of a single file, or the one of its
    /// paths given.
    pub(crate) stdout: bool,
}

/// The options that tell what the command does, as they are given: any of them with any other, and
/// the last of `-c`, `-d`, `-K`, `-t` and `-I` winning among those that exclude each other. What
/// they may be given with is checked by [`parse_flags`], and what they come to is a [`Mode`].
#[derive(Default, Clone)]
struct Flags {
    decompress: bool,
    /// Decompressing, but nothing written.
    test: bool,
    /// Listing the archives' entries (`-t`).
    list: bool,
    /// Telling all that an archive records (`-I`).
    info: bool,
    /// Printing the archive value an archive is interpreted to (`-Z interpret`, of `info` too:
    /// a command reading an archive alone, as `-I` is).
    interpret: Option<crate::interpret::As>,
    /// `--at SPEC`: listing, testing or decompressing, the archive as it was at a journal point
    /// ([`journal`]).
    at: Option<journal::At>,
    /// `--history`: the journal points of the archives listed.
    history: bool,
    /// `--tag LABEL`: the archive's state named as a journal point, nothing else changed.
    tag: Option<String>,
    /// `--diff`: what differs between two states of the archives (`--from` and `--at` pick them).
    diff: bool,
    from: Option<journal::At>,
    /// `--keep-since SPEC`: `--compact` keeping the journal points from the one `SPEC` picks on
    /// (with the states between); `--drop-history`: dropping them all, with those states.
    keep_since: Option<journal::At>,
    drop_history: bool,
    /// `--keep-until SPEC`: `--convert` of the archive as it was at the point `SPEC` picks, the
    /// states after it dropped.
    keep_until: Option<journal::At>,
    /// `--rollback SPEC`: the archive cut back in place to the point `SPEC` picks ([`crate::rollback`]).
    rollback: Option<journal::At>,
    /// `-a`: compressing, the inputs appended to an archive ([`append`]), the first input or `-o`.
    append: bool,
    /// `-s` (with `append`): what the archive holds that the inputs do not taken away too.
    sync: bool,
    /// Editing the archive (the first input) in place ([`edit`]), and writing it again of what
    /// it holds (`--compact`).
    edit: Option<edit::Edit>,
    compact: bool,
    /// `--convert`: each input written again as an Aqueous archive ([`convert`]); `-P` and `-A`
    /// put on, or taken off by `--no-passphrase` and `--no-archival`.
    convert: bool,
    no_passphrase: bool,
    no_archival: bool,
}

/// What the command does, with the options that are of it alone: the combinations of the options
/// that [`parse_flags`] lets through (any other is an error), by what `run` picks first.
pub(crate) enum Mode {
    /// Compressing (`-c`, by default), appending to an archive where `append` (`-a`, `-s`).
    Compress { append: Option<Append> },
    /// `-d` or, where `test`, `-K` (decompressing, but nothing written), the archive as it was at
    /// a journal point `at` (`--at`) where given.
    Decompress { test: bool, at: Option<journal::At> },
    /// `-t`, at a journal point `at` (`--at`) where given.
    List { at: Option<journal::At> },
    /// `-I`, or, where `interpret`, `-Z interpret` (the archive value an archive is interpreted
    /// to: of an archive alone, as `-I` is).
    Info { interpret: Option<crate::interpret::As> },
    /// `--convert`: each input written again as an Aqueous archive ([`convert`]); `-P` and `-A`
    /// put on, or taken off by `--no-passphrase` and `--no-archival`; as it was at the point
    /// `until` picks (`--keep-until`), with `points` of its journal kept.
    Convert { points: Points, until: Option<journal::At>, no_passphrase: bool, no_archival: bool },
    /// `--delete` or `--move` of paths of the archive ([`edit`]), where `compact` also writing it
    /// again of what it holds (`--compact`) with `points` of its journal kept (never
    /// [`Points::Since`]: the paths edited are not in the states between).
    Edit { edit: edit::Edit, compact: Option<Points> },
    /// `--compact` alone: the archive written again of what it holds.
    Compact(Points),
    /// `--tag LABEL`: the archive's state named as a journal point, nothing else changed.
    Tag(String),
    /// `--history`: the journal points of the archives listed.
    History,
    /// `--diff`: what differs between two states of the archives (`--from` and `--at` pick them).
    Diff { from: Option<journal::At>, at: Option<journal::At> },
    /// `--rollback SPEC`: the archive cut back in place to the point `SPEC` picks ([`crate::rollback`]).
    Rollback(journal::At),
}

/// What is kept of the journal points of an archive written again (`--compact`, `--convert`).
pub(crate) enum Points {
    /// Neither `--keep-since` nor `--drop-history` given.
    Unsaid,
    /// `--keep-since SPEC`: the points from the one `SPEC` picks on (with the states between).
    Since(journal::At),
    /// `--drop-history`: none of them, with their states.
    Drop,
}

/// How an archive is appended to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Append {
    /// `-a`: the inputs appended to an archive ([`append`]), the first input or `-o`.
    Add,
    /// `-s`: what the archive holds that the inputs do not taken away too.
    Sync,
}

impl Flags {
    /// The option appending as given, for messages: `-a` or `-s`.
    fn verb(&self) -> &'static str {
        if self.sync { "-s" } else { "-a" }
    }

    /// What the options come to, as `run` picks the command (the checks of [`parse_flags`] having
    /// kept out any two that are not of one command).
    fn mode(self) -> Mode {
        let points = || match (self.keep_since.clone(), self.drop_history) {
            (Some(at), _) => Points::Since(at),
            (None, true) => Points::Drop,
            (None, false) => Points::Unsaid,
        };
        match self {
            Flags { rollback: Some(at), .. } => Mode::Rollback(at),
            Flags { convert: true, .. } => Mode::Convert {
                points: points(),
                until: self.keep_until,
                no_passphrase: self.no_passphrase,
                no_archival: self.no_archival,
            },
            Flags { edit: Some(edit), compact, .. } => Mode::Edit { edit, compact: compact.then(points) },
            Flags { compact: true, .. } => Mode::Compact(points()),
            Flags { info: true, interpret, .. } => Mode::Info { interpret },
            Flags { tag: Some(label), .. } => Mode::Tag(label),
            Flags { history: true, .. } => Mode::History,
            Flags { diff: true, from, at, .. } => Mode::Diff { from, at },
            Flags { list: true, at, .. } => Mode::List { at },
            Flags { decompress: true, test, at, .. } => Mode::Decompress { test, at },
            Flags { append: true, sync, .. } => {
                Mode::Compress { append: Some(if sync { Append::Sync } else { Append::Add }) }
            }
            _ => Mode::Compress { append: None },
        }
    }
}

/// What is compressed, by input: the path found, the path as given (from the directory of `-C`
/// before it, which it is archived by) and the path in the archive that `--rename` gives it.
#[derive(Clone, Copy)]
pub(crate) struct Inputs<'a> {
    pub(crate) paths: &'a [PathBuf],
    pub(crate) given: &'a [PathBuf],
    pub(crate) renames: &'a [Option<PathBuf>],
}

impl<'a> Inputs<'a> {
    pub(crate) fn of(a: &'a Args) -> Self {
        Inputs { paths: &a.inputs, given: &a.given, renames: &a.renames }
    }

    /// The inputs from the `skip`th on.
    pub(crate) fn from(self, skip: usize) -> Self {
        Inputs { paths: &self.paths[skip..], given: &self.given[skip..], renames: &self.renames[skip..] }
    }

    /// Each input alone.
    pub(crate) fn each(self) -> impl Iterator<Item = Inputs<'a>> {
        use std::slice::from_ref as one;
        let all = self.paths.iter().zip(self.given).zip(self.renames);
        all.map(|((path, given), rename)| Inputs { paths: one(path), given: one(given), renames: one(rename) })
    }

    /// The path of the input where it is alone and not renamed.
    pub(crate) fn sole(&self) -> Option<&'a PathBuf> {
        match (self.paths, self.renames) {
            ([input], [None]) => Some(input),
            _ => None,
        }
    }

    /// The paths found, as one line.
    pub(crate) fn shown(&self) -> String {
        self.paths.iter().map(|i| i.display().to_string()).collect::<Vec<_>>().join(" ")
    }
}

/// The format of the archives made: Aqueous, or another of [`aqr_pack`] at its level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pack {
    Aqr,
    Other(aqr_pack::Format, Option<u8>),
    /// A self-extracting program ([`sfx`]).
    Sfx,
}

impl Pack {
    /// The extension of its archives.
    pub(crate) fn ext(self) -> String {
        match self {
            Pack::Aqr => ".aqr".into(),
            Pack::Other(f, _) => f.ext(),
            Pack::Sfx => ".exe".into(),
        }
    }
}

impl Args {
    /// The extension of the archives made: of an overlay archive where a base is given (`.aqo`).
    pub(crate) fn ext(&self) -> String {
        match (self.format, &self.base) {
            (Pack::Aqr, Some(_)) => ".aqo".into(),
            (f, _) => f.ext(),
        }
    }

    /// How the inputs are appended to an archive, where compressing and they are.
    pub(crate) fn append(&self) -> Option<Append> {
        match self.mode {
            Mode::Compress { append } => append,
            _ => None,
        }
    }

    /// The option appending as given, for messages: `-a` or `-s`.
    pub(crate) fn verb(&self) -> &'static str {
        if self.append() == Some(Append::Sync) { "-s" } else { "-a" }
    }

    /// Whether paths of the archive are given (`-d ARCHIVE PATH...`, `-t`, `--delete`), not all
    /// of it taken (but what `-x` leaves out).
    pub(crate) fn paths(&self) -> bool {
        self.select.as_ref().is_some_and(extract::Selection::given)
    }

    /// Whether decompressing only tests (`-K`).
    pub(crate) fn testing(&self) -> bool {
        matches!(self.mode, Mode::Decompress { test: true, .. })
    }

    /// The journal point to compare from (`--from`), of `--diff`.
    pub(crate) fn from(&self) -> Option<&journal::At> {
        match &self.mode {
            Mode::Diff { from, .. } => from.as_ref(),
            _ => None,
        }
    }

    /// The journal point asked for (`--at`), where the command takes one.
    pub(crate) fn at(&self) -> Option<&journal::At> {
        match &self.mode {
            Mode::Decompress { at, .. } | Mode::List { at } | Mode::Diff { at, .. } => at.as_ref(),
            _ => None,
        }
    }
}

pub(crate) fn parse() -> Result<Args, String> {
    parse_from(std::env::args_os().collect())
}

/// The arguments `argv` (the program's name first) as [`Args`].
pub(crate) fn parse_from(all: Vec<OsString>) -> Result<Args, String> {
    let (mut a, m) = parse_flags(all)?;
    a.mode = m.mode();
    Ok(a)
}

/// Of [`parse_from`], the arguments parsed and checked, and the options of what the command does
/// as they were given ([`Flags`]) to become its [`Mode`].
fn parse_flags(all: Vec<OsString>) -> Result<(Args, Flags), String> {
    let mut argv = all.clone().into_iter();
    let me = argv.next().map(PathBuf::from).unwrap_or_default();
    // (`--stats` alone, no input nor any other option: [`stats::alone`])
    let stats_alone =
        argv.len() > 0 && all.iter().skip(1).all(|a| a == "--stats" || a.to_string_lossy().starts_with("--stats="));
    let unaqr = me.file_stem().is_some_and(|s| s.to_string_lossy().starts_with("unaqr"));
    // (a command alone: [`complete`])
    let all: Vec<OsString> = all.iter().skip(1).cloned().collect();
    if let Some(first) = all.first().map(|f| f.to_string_lossy().into_owned())
        && (first == "--setup-autocomplete" || first.starts_with("--setup-autocomplete="))
    {
        let shell = match (first.split_once('='), &all[1..]) {
            (Some((_, s)), []) => Some(s.to_owned()),
            (None, []) => None,
            (None, [s]) => Some(s.to_string_lossy().into_owned()),
            _ => return Err("--setup-autocomplete is a command alone (no other argument)".into()),
        };
        std::process::exit(match complete::setup(shell.as_deref()) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("aqr: {e}");
                1
            }
        });
    }
    let mut m = Flags { decompress: unaqr, ..Flags::default() };
    let mut a = Args {
        mode: Mode::Compress { append: None },
        output: None,
        auto_dir: false,
        into: None,
        base: None,
        volume: None,
        force: false,
        rm: false,
        run_before: Vec::new(),
        run_after: Vec::new(),
        atomic: false,
        batch_given: false,
        journal: None,
        recompressing: Vec::new(),
        dereference: false,
        preserve: false,
        mark: None,
        quiet: false,
        verbose: false,
        opt: Options { threads: 0, ..Options::default() },
        inputs: Vec::new(),
        given: Vec::new(),
        dir: PathBuf::new(),
        renames: Vec::new(),
        stats: None,
        ipc: false,
        json: false,
        format: Pack::Aqr,
        level: None,
        passphrase: false,
        pass_from: Vec::new(),
        exclude: Exclude::default(),
        attributes: Vec::new(),
        each: false,
        select: None,
        names: names::Opts::default(),
        links: extract::Links::Inside,
        stdin: false,
        stdout: false,
    };
    // (by the number of inputs before it, `--rename`'s place and value)
    let mut renames: Vec<(usize, PathBuf)> = Vec::new();
    let (mut stats, mut stats_to) = (false, Vec::new());
    let mut format = None;
    let mut sfx = false;
    let mut null = false;
    // (`--files-from -`: standard input taken by a list)
    let (mut list_stdin, mut listed) = (false, false);
    let mut memory = None;
    let mut application_bound = None;
    let (mut dictionary_registry, mut module_registry) = (Vec::new(), Vec::new());
    // (`--lossy[=SPEC]`, checked once all are read)
    let mut lossy: Option<String> = None;
    // (`-C`: the directory so far, by input the one it was given in, and the last given)
    let (mut dir, mut dirs, mut last_dir) = (PathBuf::new(), Vec::new(), None);
    // (`-Z`: the developer options, set once all are read)
    let mut zopts = Vec::new();
    let mut lex = Lexer { argv, short: Default::default(), only_inputs: false };
    while let Some(tok) = lex.next() {
        let (s, mut inline) = match tok {
            Tok::Input(i) => {
                a.inputs.push(i.into());
                dirs.push(dir.clone());
                continue;
            }
            Tok::Opt(s, inline) => (s, inline),
        };
        // (as given: a path need not be Unicode; [`text`] for the others)
        let mut value = |name: &str| match inline.take() {
            Some(v) => Ok(v),
            None => lex.value().ok_or(format!("{name} takes a value")),
        };
        match &*s {
            "-h" | "--help" => {
                // (`--help -v`, `-v --help`: the manual; what follows only looked through for -v)
                let mut verbose = a.verbose;
                while let Some(t) = lex.next() {
                    verbose |= matches!(&t, Tok::Opt(s, _) if s == "-v" || s == "--verbose");
                }
                if verbose {
                    crate::manual::open();
                }
                print!("{HELP}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("aqr {}", env!("AQR_VERSION"));
                std::process::exit(0);
            }
            "-c" | "--compress" => (m.decompress, m.list, m.info, m.interpret) = (false, false, false, None),
            "-d" | "--decompress" => {
                (m.decompress, m.test, m.list, m.info, m.interpret) = (true, false, false, false, None)
            }
            "-K" | "--test" => (m.decompress, m.test, m.list, m.info, m.interpret) = (true, true, false, false, None),
            "-t" | "--list" => (m.list, m.info, m.interpret) = (true, false, None),
            "-I" | "--info" => (m.info, m.list, m.interpret) = (true, false, None),
            "--delete" => m.edit = Some(edit::Edit::Delete),
            "--move" => m.edit = Some(edit::Edit::Move),
            "--compact" => m.compact = true,
            "--convert" => m.convert = true,
            "--no-passphrase" => m.no_passphrase = true,
            "--no-archival" => m.no_archival = true,
            // (a command, not an option: none of aqr_common::zopt's)
            "-Z" => match text(value("-Z")?) {
                z if z == "interpret" => (m.info, m.list, m.interpret) = (true, false, Some(crate::interpret::As::Is)),
                z if z == "interpret=repaired" => {
                    (m.info, m.list, m.interpret) = (true, false, Some(crate::interpret::As::Repaired))
                }
                z if z == "interpret=salvaged" => {
                    (m.info, m.list, m.interpret) = (true, false, Some(crate::interpret::As::Salvaged))
                }
                z => zopts.push(z),
            },
            "-o" | "--output" => a.output = Some(value("-o")?.into()),
            "-C" | "--directory" => {
                let to = dir.join(value("-C")?);
                if let Err(e) = fs::read_dir(&to) {
                    return Err(format!("-C {}: {e}", to.display()));
                }
                (dir, last_dir) = (to, Some(a.inputs.len()));
            }
            "--auto-dir" => a.auto_dir = true,
            "--into" => a.into = Some(value("--into")?.into()),
            "--base" | "--base-archive" => {
                let p = PathBuf::from(value(&s)?);
                let given = match s.as_str() {
                    "--base" => BaseGiven::Path(p),
                    _ => BaseGiven::Archive(p),
                };
                if a.base.replace(given).is_some() {
                    return Err("--base or --base-archive given twice".into());
                }
            }
            "-f" | "--force" => a.force = true,
            "--rm" => a.rm = true,
            "--run-before" => a.run_before.push(text(value("--run-before")?)),
            "--run-after" => a.run_after.push(text(value("--run-after")?)),
            "--atomic" => a.atomic = true,
            "-j" | "--journal" => a.journal = Some(text(value("-j")?)),
            "--at" => m.at = Some(journal::at_of(&text(value("--at")?))?),
            "--history" => m.history = true,
            "--diff" => m.diff = true,
            "--tag" => m.tag = Some(text(value("--tag")?)),
            "--from" => m.from = Some(journal::at_of(&text(value("--from")?))?),
            "--keep-since" => m.keep_since = Some(journal::at_of(&text(value("--keep-since")?))?),
            "--drop-history" => m.drop_history = true,
            "--keep-until" => m.keep_until = Some(journal::at_of(&text(value("--keep-until")?))?),
            "--rollback" => m.rollback = Some(journal::at_of(&text(value("--rollback")?))?),
            "-a" | "--append" => (m.append, m.sync) = (true, false),
            "-s" | "--sync" => (m.append, m.sync) = (true, true),
            "-L" | "--dereference" => a.dereference = true,
            "-p" | "--preserve" => a.preserve = true,
            "--mark" => a.mark = Some(meta::Marks::parse(&text(value("--mark")?))?),
            "-q" | "--quiet" => a.quiet = true,
            "-v" | "--verbose" => a.verbose = true,
            "-T" | "--threads" => a.opt.threads = text(value("-T")?).parse().map_err(|_| "-T takes a number")?,
            "-M" | "--memory" => memory = Some(text(value("-M")?)),
            "-l" | "--level" => {
                a.level = Some(text(value("-l")?));
                a.recompressing.push("-l");
            }
            "--format" => {
                sfx = false;
                format = Some(match &*text(value("--format")?) {
                    "aqr" => None,
                    "sfx" => {
                        sfx = true;
                        None
                    }
                    f => match aqr_pack::Format::by_format_name(f) {
                        Some(f) => Some(f),
                        None => {
                            let names = aqr_pack::Format::names().collect::<Vec<_>>().join(", ");
                            return Err(format!("not a format to compress into (aqr, {names}, sfx): {f}"));
                        }
                    },
                })
            }
            "--depth" => {
                a.recompressing.push("--depth");
                a.opt.depth = text(value("--depth")?).parse().map_err(|_| "--depth takes a number")?
            }
            "-B" | "--batch" => {
                a.recompressing.push("-B");
                a.opt.batch = size_of(&text(value("-B")?)).ok_or("-B takes a size (64M, 1G, ...)")?.max(1);
                a.batch_given = true;
            }
            "-b" | "--block-size" => {
                a.recompressing.push("-b");
                a.opt.block = size_of(&text(value("-b")?)).ok_or("-b takes a size (64K, 1M, ...)")?.max(1)
            }
            "-S" | "--segment-size" => {
                a.recompressing.push("-S");
                let v = text(value("-S")?);
                let hard = v.strip_suffix('!');
                let n = size_of(hard.unwrap_or(&v)).ok_or("-S takes a size (64M, 1G, ...; 100M! for volumes)")?;
                match hard {
                    Some(_) if n == 0 => return Err("-S 0!: volumes of no bytes".into()),
                    Some(_) => a.volume = Some(n as u64),
                    None => a.opt.segment = n,
                }
            }
            "-D" | "--dictionaries" => {
                a.recompressing.push("-D");
                a.opt.dictionaries = true
            }
            "-A" | "--archival" => a.opt.mirrors = true,
            "--recovery" => {
                let v = text(value("--recovery")?);
                let pct = v.strip_suffix('%').unwrap_or(&v).parse::<f64>().ok().filter(|p| *p > 0.0 && *p <= 25.0);
                let pct = pct.ok_or("--recovery takes a percentage of more than 0 up to 25 (1, 0.5%, ...)")?;
                a.opt.recovery = Some(pct / 100.0)
            }
            "--no-check" => a.opt.verify = false,
            "--lossy" => {
                a.recompressing.push("--lossy");
                lossy = Some(text(value("--lossy (what may be lost: CLASS[,CLASS...], of coding, slack, all)")?))
            }
            "--stats" => match inline.take() {
                None => stats = true,
                Some(to) => {
                    let to = PathBuf::from(to);
                    if !stats::takes(&to) {
                        return Err("--stats= takes a file named .json or .html".into());
                    }
                    stats_to.push(to);
                }
            },
            "--application-bound" => {
                let v = text(value("--application-bound")?);
                application_bound = Some(bound_of(&v)?);
            }
            "--dictionary-registry" => dictionary_registry.push(PathBuf::from(value("--dictionary-registry")?)),
            "--module-registry" => module_registry.push(PathBuf::from(value("--module-registry")?)),
            "--ipc" => a.ipc = true,
            "--json" => a.json = true,
            "--setup-autocomplete" => return Err("--setup-autocomplete is a command alone (no other argument)".into()),
            "-P" | "--passphrase" => a.passphrase = true,
            "--passphrase-from" => {
                a.pass_from = pass::Source::parse_list(&value("--passphrase-from")?)?;
            }
            "--each" => a.each = true,
            "-x" | "--exclude" => a.exclude.add(&value("-x")?)?,
            "--attributes" => a.attributes.push(value("--attributes")?.into()),
            "--null" => null = true,
            "--files-from" => {
                let from = value("--files-from")?;
                list_stdin |= stdio::is(Path::new(&from));
                listed = true;
                for p in files_from(&from, null)? {
                    if stdio::is(&p) {
                        return Err(format!("--files-from {}: - (standard input) among the paths", from.display()));
                    }
                    a.inputs.push(p);
                    dirs.push(dir.clone());
                }
            }
            "--rename" => renames.push((a.inputs.len(), value("--rename")?.into())),
            "-E" | "--encoding" => a.names.encoding = aqr_unpack::Choice::parse(&text(value("-E")?))?,
            "--normalize" => a.names.normalize = names::Opts::normalize(&text(value("--normalize")?))?,
            "--bad-names" => a.names.bad = names::Opts::bad(&text(value("--bad-names")?))?,
            "--links" => a.links = extract::Links::parse(&text(value("--links")?))?,
            // -0 to -9, and whatever level of more digits there may be (one level, not several)
            s if s.len() > 1 && s[1..].bytes().all(|b| b.is_ascii_digit()) => {
                a.level = Some(s[1..].to_string());
                a.recompressing.push("-l");
            }
            s => return Err(format!("unknown option {s}")),
        }
        if inline.is_some() {
            return Err(format!("{s} takes no value"));
        }
    }
    // (`--passphrase-from` of one source implies `-P`, but of `--convert`, where `-P` tells
    // whether a new one is needed: two are its alone)
    if !m.convert && !a.pass_from.is_empty() {
        if a.pass_from.len() > 1 {
            return Err(
                "--passphrase-from: two sources (apart by ;) are of --convert alone (a path of a ;: fd:N)".into()
            );
        }
        a.passphrase = true;
    }
    // (elsewhere they ask for what is the default, but against -P and -A)
    if a.passphrase && m.no_passphrase {
        return Err("-P with --no-passphrase".into());
    }
    if a.opt.mirrors && m.no_archival {
        return Err("-A with --no-archival".into());
    }
    // (compressing, there is no archive's mark to give, nor one to make)
    if !m.decompress
        && !m.list
        && !m.info
        && let Some(m @ (meta::Marks::Always | meta::Marks::Propagate)) = a.mark
    {
        return Err(format!("--mark={} is for extracting: compressing, keep or never", m.name()));
    }
    match aqr_common::zopt::apply(&zopts)? {
        aqr_common::zopt::Applied::Set => {
            aqr_common::mem::log_from_option();
            // (the options' defaults that `Options` took when it was made, before `-Z`: taken
            // again, as nothing else sets them)
            let d = Options::default();
            (a.opt.smaller, a.opt.description, a.opt.expansion) = (d.smaller, d.description, d.expansion);
        }
        aqr_common::zopt::Applied::Help(h) => {
            print!("{h}");
            std::process::exit(0);
        }
    }
    if stats_alone {
        let r = stats::alone(stats, &stats_to, std::io::stderr().is_terminal());
        std::process::exit(match r {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("aqr: {e}");
                1
            }
        });
    }
    // (none given, of standard input where it is not a terminal: as zstd and gzip have it)
    if a.inputs.is_empty() && !listed && !m.list && !m.info && !a.ipc && !std::io::stdin().is_terminal() {
        a.inputs.push("-".into());
        dirs.push(dir.clone());
    }
    if a.inputs.is_empty() && !a.ipc {
        return Err("no input".into());
    }
    if stats || !stats_to.is_empty() {
        a.stats = Some(stats::init(stats_to));
    }
    if a.opt.threads == 0 {
        a.opt.threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    }
    let system = (aqr_common::budget::total(), aqr_common::budget::available());
    let limit = budget(memory.as_deref(), system)?;
    aqr_common::budget::global().set_limit(limit);
    if memory.is_some() {
        // (and the heap of a recompression: it gives up past it, the data kept as it is)
        aqr_common::budget::set_attempt_limit(limit);
        // (what a user asked for also bounds the memories of an application of a module in Wasm:
        // its concurrency is lowered to fit, and it fails if it does not at 1)
        aqr_decompress::set_application_bound(limit);
    }
    if !dictionary_registry.is_empty() || !module_registry.is_empty() {
        crate::registry::set(&dictionary_registry, &module_registry)?;
    }
    match application_bound {
        // (compressing: the most an application may need to be made, which the archive's check
        // by decoding then has to allow; decompressing: the most one is let to need)
        Some(b) if !m.decompress => {
            a.opt.application_bound = Some(b);
            aqr_formula::set_application_limit(b.max(aqr_formula::SUPPORTED_BOUND));
        }
        Some(b) => aqr_formula::set_application_limit(b),
        None => {}
    }
    if let Some(spec) = &lossy {
        let modes = [
            (m.decompress || m.list || m.info, "it is for compressing"),
            (m.edit.is_some() || m.compact, "an archive edited keeps its files as they are"),
            (m.tag.is_some() || m.history || m.diff, "it is for compressing"),
            (a.opt.mirrors, "-A (an archive for preservation keeps its files as they are)"),
        ];
        if let Some((_, why)) = modes.iter().find(|m| m.0) {
            return Err(format!("--lossy: {why}"));
        }
        a.opt.lossy = Some(aqr_compress::lossy::Lossy::parse(spec)?);
    }
    // (the command line of --ipc: its requests bring the rest)
    if a.ipc && a.inputs.is_empty() {
        return Ok((a, m));
    }
    if let Some(o) = hooks(&a) {
        let reading = [
            (m.decompress, "-d or -K"),
            (m.list, "-t"),
            (m.info, "-I"),
            (m.tag.is_some(), "--tag"),
            (m.history, "--history"),
            (m.diff, "--diff"),
        ];
        if let Some((_, what)) = reading.iter().find(|m| m.0) {
            return Err(format!("{o} with {what} (it is of an archive written)"));
        }
    }
    if m.rollback.is_some() {
        let others = m.convert
            || m.edit.is_some()
            || m.compact
            || m.decompress
            || m.list
            || m.info
            || m.tag.is_some()
            || m.history
            || m.diff
            || m.append
            || a.journal.is_some()
            || a.output.is_some()
            || m.at.is_some()
            || m.from.is_some()
            || m.keep_since.is_some()
            || m.keep_until.is_some()
            || m.drop_history
            || a.passphrase
            || a.rm
            || hooks(&a).is_some()
            || !renames.is_empty()
            || last_dir.is_some();
        if others {
            return Err("--rollback takes a point and an archive alone (--convert --keep-until writes the state to another file)".into());
        }
        if a.inputs.len() != 1 {
            return Err("--rollback takes one archive".into());
        }
        if a.inputs.iter().any(|i| stdio::is(i)) {
            return Err("--rollback: an archive in place, not - (standard input)".into());
        }
        return Ok((a, m));
    }
    if m.convert {
        convert_args(&mut a, &m, renames, last_dir.is_some())?;
        return Ok((a, m));
    }
    if m.keep_until.is_some() {
        return Err("--keep-until is for --convert (--rollback cuts the archive back in place)".into());
    }
    if m.edit.is_some() || m.compact {
        edit_args(&mut a, &m, renames, last_dir.is_some())?;
        return Ok((a, m));
    }
    if m.keep_since.is_some() || m.drop_history {
        return Err("--keep-since and --drop-history are for --compact".into());
    }
    if m.tag.is_some() {
        if m.decompress || m.list || m.info || a.journal.is_some() || a.output.is_some() || a.rm || m.history || m.diff
        {
            return Err("--tag takes a label and an archive alone".into());
        }
        if a.inputs.len() != 1 {
            return Err("--tag takes one archive".into());
        }
        a.opt.journal = None;
        return Ok((a, m));
    }
    if m.history || m.diff {
        let what = if m.diff { "--diff" } else { "--history" };
        if m.history && m.diff {
            return Err("--history with --diff".into());
        }
        if m.decompress || m.list || m.info || a.journal.is_some() || a.output.is_some() || a.rm {
            return Err(format!("{what} takes an archive{} alone", if m.diff { " and paths" } else { "s" }));
        }
        if m.history && (m.at.is_some() || m.from.is_some()) {
            return Err("--history takes archives alone".into());
        }
        // (--diff with paths: they are taken as the inputs of -a are, below)
        if m.history {
            return Ok((a, m));
        }
    }
    if m.from.is_some() && !m.diff {
        return Err("--from is for --diff".into());
    }
    if m.at.is_some() && !(m.list || m.decompress || m.diff) {
        return Err("--at is for -t, -d, -K and --diff".into());
    }
    if let Some(label) = &a.journal {
        if m.decompress || m.list || m.info {
            return Err("-j is for compressing".into());
        }
        a.opt.journal = Some(journal::point(label, journal::now_ms()?)?);
    }
    // (of -c, -d and -K: a line of each archive, report)
    let running = matches!(m.clone().mode(), Mode::Compress { .. } | Mode::Decompress { .. });
    if a.json && !(m.list || m.diff || running) {
        return Err("--json is for -c, -d, -K, -t, --history and --diff".into());
    }
    if a.json && a.ipc {
        return Err("--json with --ipc".into());
    }
    if let Some(b) = &a.base {
        let given = b.option();
        match () {
            _ if m.interpret.is_some() => {}
            _ if m.list => return Err(format!("{given} with -t (an overlay archive is listed as it is)")),
            // (compressing: an overlay archive of what differs from the base, append::overlay)
            _ if !m.decompress && matches!(m.clone().mode(), Mode::Compress { .. }) => {
                let not = |what: &str| Err(format!("{given}: an overlay archive is not made {what}"));
                match () {
                    _ if a.passphrase => return not("encrypted (-P)"),
                    _ if a.opt.mirrors => return not("with mirror blocks (-A)"),
                    _ if a.opt.recovery.is_some() => return not("with recovery blocks (--recovery)"),
                    _ if a.each => return not("of each input (--each)"),
                    _ if a.inputs.iter().any(|i| stdio::is(i)) => return not("of standard input"),
                    _ => {}
                }
            }
            _ if !m.decompress => return Err(format!("{given} is for compressing, decompressing (-d) and -K")),
            _ if a.each => return Err(format!("{given} with several archives (--each)")),
            _ if a.inputs.len() > 1 => return Err(format!("{given} with paths of an archive (applied whole)")),
            _ if a.inputs.iter().any(|i| stdio::is(i)) => {
                return Err(format!("{given} with - (standard input)"));
            }
            _ if a.auto_dir => return Err(format!("{given} with --auto-dir")),
            _ if a.into.is_some() => return Err(format!("{given} with --into (-o names what is made)")),
            _ if a.output.as_deref().is_some_and(stdio::is) => {
                return Err(format!("{given} with -o - (standard output)"));
            }
            _ => {}
        }
    }
    if m.info {
        if a.rm || a.each || a.dereference || a.output.is_some() || !renames.is_empty() || last_dir.is_some() {
            return Err(match m.interpret.is_some() {
                true => "-Z interpret takes an archive alone".into(),
                false => "-I takes an archive and its paths alone".into(),
            });
        }
        if m.interpret.is_some() && a.inputs.len() > 1 {
            return Err("-Z interpret takes an archive alone".into());
        }
        return Ok((a, m));
    }
    if m.list {
        if a.rm {
            return Err("--rm with -t".into());
        }
        if a.output.is_some() || !renames.is_empty() || last_dir.is_some() {
            return Err("-t takes an archive and its paths alone".into());
        }
        if !a.each && a.inputs.len() > 1 {
            a.select = Some(selection(a.inputs.split_off(1), Vec::new())?);
        }
        if !a.exclude.is_empty() {
            a.select.get_or_insert_with(Default::default).exclude = std::mem::take(&mut a.exclude);
        }
    }
    if !a.exclude.is_empty() && m.info {
        return Err("-I takes an archive and its paths alone".into());
    }
    if !a.attributes.is_empty() && (m.decompress || m.list || m.info) {
        return Err("--attributes is for compressing".into());
    }
    if a.dereference && (m.decompress || m.list) {
        return Err("-L is for compressing".into());
    }
    if a.dereference && a.rm {
        // (what a link leads to is not the input's to remove, and removing the link alone
        // would not take away what was archived)
        return Err("--rm with -L".into());
    }
    if m.list {
        return Ok((a, m));
    }
    if !m.decompress {
        if a.each {
            return Err("--each is for decompressing".into());
        }
        let named = a.output.as_ref().and_then(|o| aqr_pack::Format::by_name(&os_bytes(o.as_os_str())));
        a.format = match format.unwrap_or(named) {
            None => Pack::Aqr,
            Some(f) => {
                let (range, _) = f.levels();
                let level = match &a.level {
                    None => None,
                    Some(l) => match l.parse::<u8>() {
                        Ok(n) if range.contains(&n) => Some(n),
                        _ => {
                            let (lo, hi) = (range.start(), range.end());
                            return Err(format!("not a level of {} ({lo}-{hi}): {l}", f.ext()));
                        }
                    },
                };
                if a.opt.mirrors {
                    return Err(format!("-A: {} archives are not made so here (.aqr only)", f.ext()));
                }
                if a.opt.recovery.is_some() {
                    return Err(format!("--recovery: {} archives are not made so here (.aqr only)", f.ext()));
                }
                if a.opt.lossy.is_some() {
                    return Err(format!("--lossy: {} archives are not made so here (.aqr only)", f.ext()));
                }
                if a.passphrase && !f.encrypts() {
                    return Err(format!("-P: {} archives are not encrypted here (.zip and .7z are)", f.ext()));
                }
                Pack::Other(f, level)
            }
        };
    }
    if a.format == Pack::Aqr
        && let Some(l) = &a.level
    {
        a.opt.level = l.parse()?;
    }
    if sfx && !m.decompress {
        let not = |what: &str| Err(format!("--format sfx: not with {what}"));
        match () {
            _ if m.append => return not("-a"),
            _ if a.opt.mirrors => return not("-A"),
            _ if a.opt.recovery.is_some() => return not("--recovery"),
            _ if a.passphrase => return not("-P (the program does not ask for one)"),
            _ if a.journal.is_some() => return not("-j"),
            _ => {}
        }
        a.format = Pack::Sfx;
        // (the modules the program carries named by their hashes alone)
        a.opt.modules = sfx::wasm_of;
        // (and the registered dictionaries taken only where they pay for their data, which the
        // stub does not carry and the bundle then does)
        a.opt.registered_cost = Some(aqr_archive::RegisteredCost::new(sfx::dictionary_cost()));
    }
    if let Some(n) = a.volume {
        let not = |what: &str| Err(format!("-S {}!: volumes not made {what}", size(n as f64)));
        match () {
            _ if m.decompress || m.list || m.info => return Err("-S is for compressing".into()),
            _ if m.append => return not("by appending (-a, -s)"),
            _ if a.base.is_some() => return not("of a base (--base, --base-archive)"),
            _ if a.format != Pack::Aqr => return not("but of Aqueous archives (--format)"),
            _ if a.passphrase => return not("encrypted (-P)"),
            _ if a.opt.mirrors => return not("with mirror blocks (-A)"),
            _ if a.opt.recovery.is_some() => return not("with recovery blocks (--recovery)"),
            _ if a.each => return not("of each input (--each)"),
            _ if a.journal.is_some() => return not("with a journal point (-j)"),
            _ if a.inputs.iter().any(|i| stdio::is(i)) || a.output.as_deref().is_some_and(stdio::is) => {
                return not("of standard input or output");
            }
            _ => {}
        }
    }
    if !m.decompress && a.format != Pack::Aqr && a.base.is_some() {
        return Err("--base or --base-archive: an overlay archive is of Aqueous alone (not --format)".into());
    }
    if !m.decompress {
        if last_dir == Some(a.inputs.len()) {
            return Err(format!("-C {} not before an input", dir.display()));
        }
        a.given = std::mem::take(&mut a.inputs);
        // (as tar: -C is not of the archive, the first input of -a or -s without -o)
        let archive = (m.append && a.output.is_none()) as usize;
        a.inputs = (a.given.iter().zip(&dirs).enumerate())
            .map(|(k, (i, d))| if stdio::is(i) || k < archive { i.clone() } else { d.join(i) })
            .collect();
        a.renames = vec![None; a.inputs.len()];
        for (n, to) in renames {
            let Some(k) = n.checked_sub(1) else {
                return Err(format!("--rename {} not after an input", to.display()));
            };
            if a.renames[k].replace(to).is_some() {
                return Err(format!("{}: --rename given twice", a.inputs[k].display()));
            }
        }
    } else if !a.each && a.inputs.len() > 1 {
        a.select = Some(selection(a.inputs.split_off(1), renames)?);
        if a.auto_dir {
            return Err("--auto-dir with paths of an archive".into());
        }
    } else if let Some((_, to)) = renames.first() {
        return Err(format!("--rename {} not after a path of an archive", to.display()));
    }
    if a.rm && m.test {
        return Err("--rm with -K".into());
    }
    // (what is left out, of the archive)
    if m.decompress && !a.exclude.is_empty() {
        a.select.get_or_insert_with(Default::default).exclude = std::mem::take(&mut a.exclude);
    }
    if a.rm && a.select.is_some() {
        return Err("--rm with paths of an archive, or -x (it is removed once extracted whole)".into());
    }
    if a.into.is_some() {
        let not = |what: &str| Err(format!("--into with {what}"));
        match () {
            _ if !m.decompress => return Err("--into is for decompressing (-d)".into()),
            _ if m.test => return not("-K"),
            _ if a.output.is_some() => return not("-o"),
            _ if a.auto_dir => return not("--auto-dir"),
            _ if a.inputs.iter().any(|i| stdio::is(i)) => return not("- (standard input)"),
            _ => {}
        }
    }
    if m.decompress && a.base.is_none() {
        // (refused before it is read: an overlay archive is applied to a base given, O17)
        if let Some(o) = a
            .inputs
            .iter()
            .find(|i| i.file_name().is_some_and(|n| crate::decompress::stem(&os_bytes(n)).is_some_and(|(_, o)| o)))
        {
            return Err(format!("{}: an overlay archive, applied to a base (--base or --base-archive)", o.display()));
        }
    }
    if m.decompress && a.output.is_some() && a.inputs.len() > 1 && !a.auto_dir {
        return Err("-o with several archives to decompress".into());
    }
    if list_stdin && (a.inputs.iter().any(|i| stdio::is(i)) || a.pass_from.contains(&pass::Source::Stdin)) {
        return Err("--files-from - with standard input taken otherwise too".into());
    }
    stdio_args(&mut a, &m)?;
    if a.json && a.stdout && running {
        return Err("--json with -o - (standard output)".into());
    }
    if a.stdout && hooks(&a).is_some() {
        return Err(format!("{}: an archive to standard output is no file to run it on", hooks(&a).unwrap()));
    }
    if a.format == Pack::Sfx && (a.stdin || a.stdout) {
        return Err("--format sfx: not with standard input or output".into());
    }
    a.base = a.base.map(|b| b.under(&dir));
    a.dir = dir;
    Ok((a, m))
}

/// The base given ([`Args::base`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BaseGiven {
    /// `--base PATH`: a directory or a file.
    Path(PathBuf),
    /// `--base-archive FILE`: the value of a standalone archive.
    Archive(PathBuf),
}

impl BaseGiven {
    pub(crate) fn option(&self) -> &'static str {
        match self {
            BaseGiven::Path(_) => "--base",
            BaseGiven::Archive(_) => "--base-archive",
        }
    }

    /// Of `-C`'s directory `dir` (as `-o` is).
    fn under(self, dir: &Path) -> BaseGiven {
        match self {
            BaseGiven::Path(p) => BaseGiven::Path(dir.join(p)),
            BaseGiven::Archive(p) => BaseGiven::Archive(dir.join(p)),
        }
    }
}

/// The option of the hooks given (`--run-before`, else `--run-after`), where any is.
fn hooks(a: &Args) -> Option<&'static str> {
    match (a.run_before.is_empty(), a.run_after.is_empty()) {
        (false, _) => Some("--run-before"),
        (true, false) => Some("--run-after"),
        (true, true) => None,
    }
}

/// Of [`parse`], editing an archive ([`edit`]): the archive and its paths, checked against the
/// other options given (`renames` as [`selection`] takes them; `dir`: `-C` given).
fn edit_args(a: &mut Args, m: &Flags, renames: Vec<(usize, PathBuf)>, dir: bool) -> Result<(), String> {
    let o = m.edit.map_or("--compact", edit::Edit::option);
    let modes = [
        (m.decompress && !m.test, "-d"),
        (m.test, "-K"),
        (m.list, "-t"),
        (m.info, "-I"),
        (m.append, m.verb()),
        (a.passphrase, "-P (an encrypted archive is not edited: --convert takes its encryption off)"),
        (a.opt.mirrors, "-A"),
        (a.opt.recovery.is_some(), "--recovery"),
        (a.journal.is_some(), "-j"),
        (a.output.is_some(), "-o"),
        (dir, "-C"),
        (a.rm, "--rm"),
        (a.each, "--each"),
        (a.dereference, "-L"),
        (a.auto_dir, "--auto-dir"),
        (a.json, "--json"),
        (!a.exclude.is_empty(), "-x"),
    ];
    if let Some((_, what)) = modes.iter().find(|m| m.0) {
        return Err(format!("{o} with {what}"));
    }
    if m.keep_since.is_some() && m.drop_history {
        return Err("--keep-since with --drop-history".into());
    }
    if m.keep_since.is_some() && m.edit.is_some() {
        return Err("--keep-since is for --compact alone (the paths edited are not in the states between)".into());
    }
    if (m.keep_since.is_some() || m.drop_history) && m.edit.is_some() && !m.compact {
        return Err("--drop-history is for --compact (--delete and --move alone only add)".into());
    }
    if a.inputs.iter().any(|i| stdio::is(i)) {
        return Err(format!("{o}: an archive in place, not - (standard input)"));
    }
    if m.edit != Some(edit::Edit::Move)
        && let Some((_, to)) = renames.first()
    {
        return Err(format!("{o}: --rename {} (paths are taken out)", to.display()));
    }
    match m.edit {
        None if a.inputs.len() != 1 => return Err("--compact alone takes an archive alone".into()),
        None => {}
        Some(_) if a.inputs.len() < 2 => return Err(format!("{o} takes an archive and its paths")),
        Some(_) => a.select = Some(selection(a.inputs.split_off(1), renames)?),
    }
    if m.edit == Some(edit::Edit::Move)
        && let Some(sel) = &a.select
        && let Some(k) = sel.paths.iter().position(|p| p.1.is_none())
    {
        return Err(format!("--move: {} without --rename TO after it", sel.shown(k)));
    }
    if let Some(l) = &a.level {
        a.opt.level = l.parse()?;
    }
    Ok(())
}

/// Of [`parse`], converting archives ([`convert`]): the inputs, checked against the other options
/// given (`dir`: `-C` given).
fn convert_args(a: &mut Args, m: &Flags, renames: Vec<(usize, PathBuf)>, dir: bool) -> Result<(), String> {
    let modes = [
        (m.decompress && !m.test, "-d"),
        (m.test, "-K"),
        (m.list, "-t"),
        (m.info, "-I"),
        (m.append, m.verb()),
        (m.edit.is_some(), m.edit.map_or("", edit::Edit::option)),
        (m.compact, "--compact (--convert keeps the archive as it is, but with --keep-since or --drop-history)"),
        (m.tag.is_some(), "--tag"),
        (m.history, "--history"),
        (m.diff, "--diff"),
        (m.at.is_some(), "--at"),
        (m.from.is_some(), "--from"),
        (a.journal.is_some(), "-j"),
        (dir, "-C"),
        (a.rm, "--rm"),
        (a.each, "--each"),
        (a.dereference, "-L"),
        (a.auto_dir, "--auto-dir"),
        (a.json, "--json"),
        (!renames.is_empty(), "--rename"),
        (hooks(a).is_some(), hooks(a).unwrap_or("")),
        (a.format != Pack::Aqr, "--format (it writes Aqueous archives)"),
        (!a.exclude.is_empty(), "-x"),
    ];
    if let Some((_, what)) = modes.iter().find(|m| m.0) {
        return Err(format!("--convert with {what}"));
    }
    if m.keep_since.is_some() && m.drop_history {
        return Err("--keep-since with --drop-history".into());
    }
    if a.pass_from.len() > 2 {
        return Err("--passphrase-from: at most two sources (the input's;-P's)".into());
    }
    if a.inputs.iter().any(|i| stdio::is(i)) {
        return Err("--convert: an archive in a file, not - (standard input)".into());
    }
    if a.output.as_ref().is_some_and(|o| stdio::is(o)) {
        return Err("--convert: -o to a file, not - (standard output)".into());
    }
    if a.output.is_some() && a.inputs.len() > 1 {
        return Err("--convert: -o with several inputs".into());
    }
    if let Some(l) = &a.level {
        a.opt.level = l.parse()?;
    }
    Ok(())
}

/// An argument as [`Lexer`] reads it: an input, or an option (`-x` or `--long`) with the value
/// given in the same argument (`-xVALUE`, `--long=VALUE`).
enum Tok {
    Input(OsString),
    Opt(String, Option<OsString>),
}

/// The short options that take a value: in a bundle (`-cfo OUT`), the rest of the argument is
/// theirs (`-oOUT`), or else the next argument.
const SHORT_VALUES: &[u8] = b"oCTMlBbSExjZ";

/// Reads the arguments as options and inputs, getopt's way: short options bundled (`-cf`), a
/// value joined to its option (`-T8`, `--memory=2G`), `--` ending the options, `-` an input
/// (standard input or output). The digits of a level (`-10`) are one option.
struct Lexer {
    argv: std::vec::IntoIter<OsString>,
    /// The options left of the bundle being read.
    short: std::collections::VecDeque<Tok>,
    only_inputs: bool,
}

impl Lexer {
    pub(crate) fn next(&mut self) -> Option<Tok> {
        if let Some(t) = self.short.pop_front() {
            return Some(t);
        }
        let arg = self.argv.next()?;
        let b = arg.as_encoded_bytes();
        if self.only_inputs || b.len() < 2 || b[0] != b'-' {
            return Some(Tok::Input(arg));
        }
        if b == b"--" {
            self.only_inputs = true;
            return self.next();
        }
        // SAFETY: split after ASCII, of an `OsStr`'s bytes
        let os = |b: &[u8]| unsafe { OsStr::from_encoded_bytes_unchecked(b) }.to_owned();
        if let Some(long) = b.strip_prefix(b"--") {
            return Some(match long.iter().position(|&c| c == b'=') {
                Some(i) => Tok::Opt(format!("--{}", String::from_utf8_lossy(&long[..i])), Some(os(&long[i + 1..]))),
                None => Tok::Opt(format!("--{}", String::from_utf8_lossy(long)), None),
            });
        }
        let mut i = 1;
        while i < b.len() {
            let c = b[i];
            if c.is_ascii_digit() {
                let n = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
                self.short.push_back(Tok::Opt(format!("-{}", String::from_utf8_lossy(&b[i..i + n])), None));
                i += n;
                continue;
            }
            let name = format!("-{}", if c.is_ascii() { char::from(c).to_string() } else { "?".into() });
            if SHORT_VALUES.contains(&c) {
                let rest = (i + 1 < b.len()).then(|| os(&b[i + 1..]));
                self.short.push_back(Tok::Opt(name, rest));
                break;
            }
            self.short.push_back(Tok::Opt(name, None));
            i += 1;
        }
        self.short.pop_front()
    }

    /// The next argument as it is, an option's value.
    pub(crate) fn value(&mut self) -> Option<OsString> {
        self.argv.next()
    }
}

/// Of the arguments parsed, standard input and output (`-`): where they are taken, and what
/// they are not taken with.
fn stdio_args(a: &mut Args, m: &Flags) -> Result<(), String> {
    a.stdin = a.inputs.iter().any(|i| stdio::is(i));
    let to = a.output.as_deref().is_some_and(stdio::is);
    if a.stdin && a.inputs.len() > 1 {
        return Err(match m.decompress {
            true => "- (standard input): an archive alone, of no paths given".into(),
            false => "- (standard input): the only input".into(),
        });
    }
    if a.stdin && a.rm {
        return Err("--rm with - (standard input)".into());
    }
    if a.stdin && a.passphrase && a.pass_from.first().is_none_or(|f| *f == pass::Source::Stdin) {
        // (a line of standard input, or the terminal: neither to be taken where it is the input)
        return Err("-P with - (standard input): the passphrase is read from it (--passphrase-from)".into());
    }
    if a.stdin && !m.decompress && a.renames.iter().any(Option::is_some) {
        return Err("--rename of - (standard input): an archive of a single file has no names".into());
    }
    a.stdout = !m.test && (to || (a.stdin && a.output.is_none()));
    if !a.stdout {
        return Ok(());
    }
    for (bad, what) in [(m.append, m.verb()), (a.auto_dir, "--auto-dir"), (a.each, "--each"), (a.ipc, "--ipc")] {
        if bad {
            return Err(format!("{what} with -o - (standard output)"));
        }
    }
    if !m.decompress {
        if std::io::stdout().is_terminal() && !a.force {
            return Err("not writing an archive to a terminal (-f to)".into());
        }
        // (written as it is made, never written over: nothing to commit)
        a.atomic = true;
    }
    Ok(())
}

/// The paths listed in file `from` (`-`: standard input) for `--files-from`: a line each, its
/// end (`\n`, `\r\n`) left out; or, where `null`, ended by NUL each. Empty ones left out.
fn files_from(from: &OsStr, null: bool) -> Result<Vec<PathBuf>, String> {
    let err = |e: std::io::Error| format!("--files-from {}: {e}", from.display());
    let mut b = Vec::new();
    match stdio::is(Path::new(from)) {
        true => std::io::Read::read_to_end(&mut std::io::stdin().lock(), &mut b).map_err(err)?,
        false => std::io::Read::read_to_end(&mut fs::File::open(from).map_err(err)?, &mut b).map_err(err)?,
    };
    let end = if null { 0 } else { b'\n' };
    Ok(b.split(|&c| c == end)
        .map(|l| if null { l } else { l.strip_suffix(b"\r").unwrap_or(l) })
        .filter(|l| !l.is_empty())
        .map(|l| PathBuf::from(os_from(l)))
        .collect())
}

/// An option's value as text (any of it not Unicode replaced), where it is not a path.
fn text(v: std::ffi::OsString) -> String {
    v.to_string_lossy().into_owned()
}

/// Path `p` of an archive as given: its names, encoded as the tree's (`.` left out).
pub(crate) fn path_names(p: &Path) -> Result<Vec<Vec<u8>>, String> {
    // (on Windows, `\` is `/` too)
    let bytes = os_bytes(p.as_os_str());
    let names: Vec<Vec<u8>> =
        bytes.split(|&b| b == b'/').filter(|n| !n.is_empty() && *n != b".").map(name_from).collect();
    if names.is_empty() || names.iter().any(|n| n == b"..") {
        return Err(format!("{}: not a path in an archive", p.display()));
    }
    Ok(names)
}

/// The paths of an archive given, `paths` (patterns: [`Pattern`]), with `renames` (each by the
/// number of inputs before it, the archive's too): each path's pattern, and where it goes.
fn selection(paths: Vec<PathBuf>, renames: Vec<(usize, PathBuf)>) -> Result<extract::Selection, String> {
    let mut out: Vec<(Pattern, Option<PathBuf>)> = Vec::new();
    for p in &paths {
        out.push((path_pattern(p)?, None));
    }
    for (n, to) in renames {
        let Some(k) = n.checked_sub(2) else {
            return Err(format!("--rename {} not after a path of an archive", to.display()));
        };
        if !out[k].0.is_path() {
            return Err(format!("{}: --rename of a pattern (a path as it is takes one)", paths[k].display()));
        }
        if out[k].1.replace(to).is_some() {
            return Err(format!("{}: --rename given twice", paths[k].display()));
        }
    }
    // (of paths as they are: patterns may match the same entries, which are taken once)
    for (i, a) in out.iter().enumerate() {
        let Some(a) = a.0.keys() else { continue };
        let under = |b: &(Pattern, Option<PathBuf>)| b.0.keys().is_some_and(|b| a.starts_with(&b));
        if let Some(j) = out.iter().enumerate().position(|(j, b)| j != i && under(b)) {
            return Err(match out[j].0.keys() == Some(a) {
                true => format!("{}: given twice", paths[i].display()),
                false => format!("{}: under {}, given too", paths[i].display(), paths[j].display()),
            });
        }
    }
    Ok(extract::Selection { paths: out, exclude: Default::default() })
}

/// The pattern of path `p` in an archive (on Windows, `\` is `/` too).
fn path_pattern(p: &Path) -> Result<Pattern, String> {
    let bytes = os_bytes(p.as_os_str());
    let names = crate::pattern::split(&bytes);
    if names.is_empty() || names.contains(&&b".."[..]) {
        return Err(format!("{}: not a path in an archive", p.display()));
    }
    Ok(Pattern::new(&names, p.to_string_lossy().into_owned()))
}
