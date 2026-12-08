//! Module names for a fatal signal's or exception's report, added at the next start (SET-075, PLAT-061).
//!
//! The handler for a fatal signal or exception may not allocate, so it writes raw addresses. With address space
//! layout randomisation those addresses mean nothing without the crashed process's own module bases: a later
//! process loads the same files elsewhere. So on Linux the handler also copies the crashed process's executable
//! mappings from `/proc/self/maps` (start, end, file offset and the file's name) into the report, using buffers
//! allocated at installation. The next start reads both back and names, for each code address, the module that held
//! it and the offset within that file. Elsewhere the handler records no module list, and the added section says so.

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::Path;

/// Starts the part of a report the fatal handler writes.
pub(super) const FATAL_SECTION: &str = "--- Fatal OS error ---";
/// Starts the crashed process's executable mappings, one `start-end offset name` line each (hexadecimal).
pub(super) const MODULES_SECTION: &str =
    "--- Modules (executable mappings: start-end, file offset, name) ---";
/// Starts the section the next start adds.
pub const MODULE_NAMES_SECTION: &str = "--- Module names (added at the next start) ---";

/// The report lines whose addresses are code addresses worth naming. The stack pointer is not.
const CODE_ADDRESSES: [&str; 2] = ["Instruction pointer", "Fault address"];

struct Mapping<'a> {
    start: u64,
    end: u64,
    offset: u64,
    name: &'a str,
}

/// The section the next start adds to a fatal signal's or exception's `report` (SET-075): each code address with the
/// module that held it and the offset within that module's file, from the module list the crashed process recorded.
///
/// `None` when `report` is not from the fatal handler or already has the section, so a report is changed at most
/// once.
#[must_use]
pub fn module_names_section(report: &str) -> Option<String> {
    if !report.contains(FATAL_SECTION) || report.contains(MODULE_NAMES_SECTION) {
        return None;
    }
    let addresses: Vec<(&str, u64)> = report
        .lines()
        .filter_map(|line| {
            let (label, value) = line.split_once(':')?;
            let label = label.trim();
            let address = value.trim().strip_prefix("0x")?;
            if !CODE_ADDRESSES.contains(&label) {
                return None;
            }
            Some((label, u64::from_str_radix(address, 16).ok()?))
        })
        .collect();
    let mappings: Option<Vec<Mapping<'_>>> = report.split_once(MODULES_SECTION).map(|(_, listing)| {
        listing
            .lines()
            .skip(1)
            .take_while(|line| !line.trim().is_empty())
            .filter_map(parse_mapping)
            .collect()
    });

    let mut out = format!("\n{MODULE_NAMES_SECTION}\n");
    match mappings {
        _ if addresses.is_empty() => out.push_str("(the report holds no code addresses)\n"),
        None => out.push_str(
            "(not resolved: the crashed process recorded no module list, which only the Linux handler records)\n",
        ),
        Some(mappings) => {
            for (label, address) in addresses {
                let _ = write!(out, "{label}: {address:#x} ");
                match mappings
                    .iter()
                    .find(|mapping| (mapping.start..mapping.end).contains(&address))
                {
                    Some(mapping) => {
                        let offset = address - mapping.start + mapping.offset;
                        let _ = writeln!(out, "{}+{offset:#x}", mapping.name);
                    }
                    None => out.push_str("(not in a listed module)\n"),
                }
            }
            out.push_str("(offsets are within the module's file, from the crashed process's own memory map)\n");
        }
    }
    Some(out)
}

/// One `start-end offset name` line of the module list.
fn parse_mapping(line: &str) -> Option<Mapping<'_>> {
    let mut fields = line.splitn(3, ' ');
    let (start, end) = fields.next()?.split_once('-')?;
    let offset = fields.next()?;
    let name = fields.next()?;
    Some(Mapping {
        start: u64::from_str_radix(start, 16).ok()?,
        end: u64::from_str_radix(end, 16).ok()?,
        offset: u64::from_str_radix(offset, 16).ok()?,
        name,
    })
}

/// Adds [`module_names_section`] to `report`, a file the crash handler wrote, unless it has one or the report would
/// pass `max_bytes`. Returns whether it changed the file.
pub(super) fn add_module_names(report: &Path, max_bytes: usize) -> io::Result<bool> {
    let bytes = fs::read(report)?;
    let Some(section) = module_names_section(&String::from_utf8_lossy(&bytes)) else {
        return Ok(false);
    };
    if bytes.len() + section.len() > max_bytes {
        return Ok(false);
    }
    let mut file = OpenOptions::new().append(true).open(report)?;
    file.write_all(section.as_bytes())?;
    file.flush()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A report as the Linux handler writes it, with synthetic addresses and mappings.
    fn fatal_report(modules: Option<&str>) -> String {
        let mut report = format!(
            "{}Program:   synthetic 0.0.0\nOS:        Synthetic OS\nCPU Arch:  x86_64\n\n{FATAL_SECTION}\n\
             Signal:    SIGSEGV\nSignal number: 11\nFault address: 0x10\n\n--- Backtrace (raw registers) ---\n\
             Instruction pointer: 0x5555000012ab\nStack pointer:       0x7ffc00001000\n",
            super::super::REPORT_HEADER
        );
        if let Some(modules) = modules {
            let _ = write!(report, "\n{MODULES_SECTION}\n{modules}");
        }
        report
    }

    const MODULES: &str = "555500000000-555500001000 00000000 synthetic-client\n\
                           555500001000-555500003000 00001000 synthetic-client\n\
                           7f0000000000-7f0000010000 00028000 libsynthetic.so.6\n";

    /// SET-075: the next start names the module and file offset of each code address from the crashed process's
    /// module list; an address outside every module says so, and the stack pointer is left alone.
    #[test]
    fn set_075_raw_addresses_get_module_names_at_the_next_start() {
        let section = module_names_section(&fatal_report(Some(MODULES))).unwrap();
        assert!(
            section.starts_with(&format!("\n{MODULE_NAMES_SECTION}\n")),
            "{section}"
        );
        // 0x5555000012ab lies 0x2ab into the second mapping, which starts at file offset 0x1000.
        assert!(
            section.contains("\nInstruction pointer: 0x5555000012ab synthetic-client+0x12ab\n"),
            "{section}"
        );
        assert!(
            section.contains("\nFault address: 0x10 (not in a listed module)\n"),
            "{section}"
        );
        assert!(!section.contains("Stack pointer"), "{section}");

        let library = fatal_report(Some(MODULES)).replace("0x5555000012ab", "0x7f0000000040");
        let section = module_names_section(&library).unwrap();
        assert!(
            section.contains("\nInstruction pointer: 0x7f0000000040 libsynthetic.so.6+0x28040\n"),
            "{section}"
        );
    }

    /// SET-075: without a module list (another OS, or a report from before the handler kept one) the section says the
    /// addresses could not be named.
    #[test]
    fn set_075_without_a_module_list_the_section_says_so() {
        let section = module_names_section(&fatal_report(None)).unwrap();
        assert!(
            section.contains("not resolved: the crashed process recorded no module list"),
            "{section}"
        );
    }

    /// SET-075: a report that already has module names, and a panic's report, are left as they are.
    #[test]
    fn set_075_a_report_with_module_names_is_not_changed_again() {
        let report = fatal_report(Some(MODULES));
        let named = format!("{report}{}", module_names_section(&report).unwrap());
        assert_eq!(module_names_section(&named), None);
        let panic = format!(
            "{}program: synthetic\n--- Backtrace ---\n",
            super::super::REPORT_HEADER
        );
        assert_eq!(module_names_section(&panic), None);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crash-20261208-101010.txt");
        fs::write(&path, &report).unwrap();
        assert!(add_module_names(&path, 1024 * 1024).unwrap());
        let once = fs::read(&path).unwrap();
        assert_eq!(once, named.as_bytes());
        assert!(!add_module_names(&path, 1024 * 1024).unwrap());
        assert_eq!(fs::read(&path).unwrap(), once);

        // A section that would take the report past its cap is not added.
        let capped = dir.path().join("crash-20261208-101011.txt");
        fs::write(&capped, &report).unwrap();
        assert!(!add_module_names(&capped, report.len() + 10).unwrap());
        assert_eq!(fs::read(&capped).unwrap(), report.as_bytes());
    }
}
