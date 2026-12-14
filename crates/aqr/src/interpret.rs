//! `aqr -Z interpret ARCHIVE` (a verb, though of `-Z`: not stable across versions): the archive
//! value an Aqueous archive is interpreted to (spec, "Archive model"), in EDN on standard output,
//! as the conformance suite writes it (`conformance/case.cddl`, [`aqr_archive::interpret`]).
//! The archive is located and decrypted as `-K` does, but nothing repaired from mirror blocks
//! nor salvaged: its failure is told by the exit code as `-K`'s is.
//!
//! `-Z interpret=repaired` interprets it repaired first (spec, "Repair", which a decompressor may
//! do before interpreting): its blocks restored from mirror blocks and recovery sets, its footer
//! made again, but nothing salvaged. Where bytes are left that are not to be trusted (of encrypted
//! chunks not authenticating) or that only salvaging would give up, it is invalid, as is a payload
//! cut short after an encrypted chunk. `-Z interpret=salvaged` salvages it (spec, "Salvage"):
//! repaired as salvaging does, each file or fork lost `null` in place of its content.
//!
//! `--base-archive FILE` gives an overlay archive its base, the value of a standalone archive
//! ([`aqr_archive::interpret::overlay_value`]); whatever fails of that archive is a base
//! failure. `--base PATH` gives it the directory or file at `PATH` as applying reads it, its
//! nodes alone (no metadata: [`aqr_archive::interpret::bare_value`]). A standalone archive's value is its own, whatever the base.

use std::io::Write;

use crate::args::BaseGiven;
use crate::{Args, exit};

/// How the archive is interpreted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum As {
    /// As it is.
    Is,
    /// Repaired first.
    Repaired,
    /// Salvaged: repaired as salvaging does, its files lost `null` ([`aqr_archive::interpret::salvaged_value`]).
    Salvaged,
}

pub fn interpret(a: &Args, how: As) -> Result<(), String> {
    let input = &a.inputs[0];
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", input.display());
    let invalid = |why: &str| {
        exit::note(exit::Code::Invalid);
        Err(err(&why))
    };
    let c = crate::map_archive(input, &input.display())?;
    let sealed = aqr_archive::envelope::is_encrypted(&c) || aqr_archive::envelope::is_damaged_encrypted(&c);
    let (decrypted, erased) = match sealed {
        true => {
            let (d, erased) = crate::decrypt(&c, input, a.opt.threads)?;
            (Some(d), erased)
        }
        false => (None, Vec::new()),
    };
    if how == As::Is && !erased.is_empty() {
        return invalid("encrypted chunks not authenticating");
    }
    let payload = match decrypted.as_deref() {
        Some(d) => d,
        None => crate::located(&c, input, a.quiet),
    };
    let repaired = match how {
        As::Is => None,
        As::Repaired | As::Salvaged => {
            let salvage = how == As::Salvaged;
            let check = match sealed {
                true => aqr_archive::mirror::check_sealed(payload, &erased, false),
                false => aqr_archive::mirror::check(payload),
            };
            let r = aqr_archive::mirror::repair(payload, &check, salvage, &erased)
                .map_err(|e| err(&format!("repairing: {}", exit::seen(e))))?;
            let untrusted = r.as_ref().map_or(!erased.is_empty(), |r| !r.untrusted.is_empty());
            if untrusted {
                return invalid("encrypted chunks not authenticating, not restored");
            }
            if !salvage && r.as_ref().is_some_and(|r| !r.lost.is_empty()) {
                return invalid("damaged: bytes lost (only salvaging gives the rest)");
            }
            r
        }
    };
    let read = repaired.as_ref().map_or(payload, |r| &r.bytes);
    let decoder = crate::Decoder::new(a.opt.threads);
    let fs_base;
    let base: Option<(Vec<u8>, &dyn aqr_archive::Base)> = match &a.base {
        Some(BaseGiven::Archive(f)) => {
            let (v, b) = base_archive(f, a, true)?;
            fs_base = Box::new(b) as Box<dyn aqr_archive::Base>;
            Some((v.unwrap_or_default(), &*fs_base))
        }
        // (its value of its nodes alone: no metadata read)
        Some(BaseGiven::Path(p)) => {
            let value = crate::apply::fs_value(p).inspect_err(|_| exit::note(exit::Code::Base))?;
            fs_base = Box::new(crate::apply::FsBase::new(p.clone()));
            Some((aqr_archive::interpret::bare_value(&value), &*fs_base))
        }
        None => None,
    };
    let value = match (how, &base) {
        (As::Salvaged, _) => aqr_archive::interpret::salvaged_value(read, sealed, &decoder, a.opt.threads),
        (_, None) => aqr_archive::interpret::archive_value(read, sealed, &decoder, a.opt.threads),
        (_, Some((value, base))) => {
            let runner = aqr_archive::WithBase { runner: &decoder, base: *base };
            aqr_archive::interpret::overlay_value(read, sealed, &runner, a.opt.threads, value)
        }
    };
    let value = value.map_err(|e| err(&exit::seen(e)))?;
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", aqr_archive::interpret::edn(&value)).and_then(|_| out.flush()).map_err(|e| e.to_string())
}

/// The base of `--base-archive FILE` (`path`): its archive value (as [`aqr_archive::interpret::archive_value`]
/// makes it, where `value`) and its files, decoded into memory. Whatever fails of it is a base
/// failure (as a base not read is).
pub(crate) fn base_archive(
    path: &std::path::Path,
    a: &Args,
    value: bool,
) -> Result<(Option<Vec<u8>>, aqr_archive::ValueBase), String> {
    let fail = |e: &dyn std::fmt::Display| {
        exit::note(exit::Code::Base);
        format!("{} (the base): {e}", path.display())
    };
    let c = crate::map_archive(path, &"reading").map_err(|e| fail(&e))?;
    let sealed = aqr_archive::envelope::is_encrypted(&c);
    let decrypted = match sealed {
        true => Some(crate::decrypt(&c, path, a.opt.threads).map_err(|e| fail(&e))?.0),
        false => None,
    };
    let payload = match decrypted.as_deref() {
        Some(d) => d,
        None => crate::located(&c, path, a.quiet),
    };
    if payload.starts_with(&aqr_archive::OVERLAY_HEADER_MAGIC) {
        return Err(fail(&"an overlay archive, not the value of one"));
    }
    let decoder = crate::Decoder::new(a.opt.threads);
    let value = match value {
        true => Some(
            aqr_archive::interpret::archive_value(payload, sealed, &decoder, a.opt.threads).map_err(|e| fail(&e))?,
        ),
        false => None,
    };
    let files = match sealed {
        true => aqr_archive::open_payload(payload, &decoder).and_then(|a| a.value(1)),
        false => aqr_archive::decode_value_with(payload, &decoder, a.opt.threads),
    };
    Ok((value, aqr_archive::ValueBase::new(files.map_err(|e| fail(&e))?)))
}
