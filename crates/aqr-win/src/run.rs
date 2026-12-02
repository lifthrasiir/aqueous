//! The work: `aqr --ipc` run on the paths (a `run`), what it tells taken into a [`RunningJob`] (aqr-ipc)
//! that the window shows ([`crate::dialog::progress`]), and what came of it shown at the end.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use aqr_ipc::{Outcome, Point, RunningJob, Verb, outcome};

use crate::dialog::{self, Icon};
use crate::options;

/// Runs `aqr` on `paths` (`-P` where `encrypt`; compressing, into archives of `format`, `aqr`
/// or another that `aqr --format` takes), and shows how far it is.
pub fn run(verb: Verb, paths: Vec<PathBuf>, encrypt: bool, format: &str) -> ExitCode {
    drive(verb, aqr_ipc::command(&aqr_ipc::aqr(), verb, paths, encrypt, format))
}

/// "Extract to…": asks for a folder (opened at the archives' own), and runs `aqr` extracting
/// each archive of `paths` into it as it is ([`aqr_ipc::command_into`]: the folder the root of
/// what each holds), showing how far it is; nothing where none is picked.
pub fn run_into(paths: Vec<PathBuf>) -> ExitCode {
    let title = match &paths[..] {
        [one] => aqr_l10n::win::extract_to_title(aqr_ipc::file_name(one)),
        _ => aqr_l10n::win::extract_to_title_many(paths.len()),
    };
    let start = paths[0].parent();
    let Some(into) = aqr_win_common::folder::pick(
        std::ptr::null_mut(),
        start,
        Some(&title),
        Some(aqr_l10n::win::extract_to_button()),
    ) else {
        return ExitCode::SUCCESS;
    };
    drive(Verb::Extract, aqr_ipc::command_into(&aqr_ipc::aqr(), paths, &into))
}

/// Runs `aqr` extracting `archive` as it was at `point`, into a folder beside it named after the
/// version ([`aqr_ipc::version_folder`]), and shows how far it is.
pub fn run_at(archive: &Path, point: &Point) -> ExitCode {
    let into = aqr_ipc::version_folder(archive, point);
    drive(Verb::Extract, aqr_ipc::command_at(&aqr_ipc::aqr(), archive, point, &into))
}

/// Runs `aqr` writing `archive` as it was at `point` into a new archive beside it named after
/// the version ([`aqr_ipc::version_archive`]: the later versions left out), and shows how far it is.
pub fn run_keep_until(archive: &Path, point: &Point) -> ExitCode {
    let into = aqr_ipc::version_archive(archive, point);
    drive(Verb::Convert, aqr_ipc::command_keep_until(&aqr_ipc::aqr(), archive, point, &into))
}

/// Runs `aqr` adding `paths` to `archive` under `dir` in it ([`aqr_ipc::command_add`]: the
/// Explorer folders' drops), and shows how far it is.
pub fn run_add(archive: &Path, dir: &str, paths: &[PathBuf]) -> ExitCode {
    drive(Verb::Compress, aqr_ipc::command_add(&aqr_ipc::aqr(), archive, dir, paths))
}

/// Runs `aqr --ipc` beside the compression dialog on `paths` ([`options::open`]): it finds out
/// what they are as the options are chosen (inventories), and once the user presses Compress it
/// makes the archive (its run), the window of how far it is shown and what came of it.
pub fn run_options(mut paths: Vec<PathBuf>) -> ExitCode {
    paths.sort();
    let cmd = aqr_ipc::session_command(&aqr_ipc::aqr(), paths[0].parent());
    let job = match RunningJob::spawn(Verb::Compress, cmd, 1) {
        Ok(j) => j,
        Err(e) => return not_run(Verb::Compress, &e),
    };
    let status = match options::open(Some(job.clone()), paths) {
        Some(args) => {
            job.ipc.run(&args);
            dialog::progress(&job)
        }
        // (given up: nothing to wait for)
        None => {
            job.ipc.cancel();
            job.wait()
        }
    };
    conclude(&job, status)
}

/// Tells that `aqr` of `verb` did not run, as `what`.
fn not_run(verb: Verb, what: &str) -> ExitCode {
    dialog::message(Icon::Error, &verb.failed(""), what, None);
    ExitCode::FAILURE
}

/// Runs `run`, the window of how far it is shown and what came of it.
fn drive(verb: Verb, run: aqr_ipc::Run) -> ExitCode {
    match RunningJob::start(verb, run) {
        Ok(job) => {
            let status = dialog::progress(&job);
            conclude(&job, status)
        }
        Err(e) => not_run(verb, &e),
    }
}

/// What came of `job`, which ended with `status`: shown where it failed (or, testing, what was
/// found).
fn conclude(job: &RunningJob, status: Option<std::process::ExitStatus>) -> ExitCode {
    let s = job.ipc.state.lock().unwrap();
    let name = s.name();
    match outcome(job.ipc.verb, job.ipc.count, &s, status, &name) {
        Outcome::Failed { main, text, log } => {
            dialog::message(Icon::Error, &main, &text, log.as_deref());
            ExitCode::FAILURE
        }
        Outcome::Tested { main, text } => {
            dialog::message(Icon::Information, &main, &text, None);
            ExitCode::SUCCESS
        }
        Outcome::Silent => ExitCode::FAILURE,
        Outcome::Done => {
            // (what aqr told of the archives made: a self-extracting program not signed)
            if let Some((main, text)) = aqr_ipc::notice(&s) {
                dialog::message(Icon::Warning, &main, &text, None);
            }
            ExitCode::SUCCESS
        }
    }
}
