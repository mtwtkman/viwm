//! On-demand dmenu window selector. Titles are data, never command/argv.
//! Anonymous, bounded files avoid blocking on child pipes or persisting titles.
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    os::fd::{AsRawFd, FromRawFd},
    path::Path,
};

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

pub(crate) const MAX_ENTRIES: usize = 1024;
const MAX_RESPONSE: u64 = 4096;

pub(crate) struct Entry {
    pub(crate) row: String,
    pub(crate) surface: WlSurface,
}

pub(crate) fn app_label(text: &str) -> String {
    text.chars()
        .take(128)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

pub(crate) fn row(
    id: usize,
    workspace: u32,
    tab: usize,
    focused: bool,
    title: &str,
    app: &str,
) -> String {
    let marker = if focused { "*" } else { " " };
    let title = if title.is_empty() {
        "(untitled)"
    } else {
        title
    };
    format!("#{id} [{workspace}:{tab}]{marker} {title} ({app})")
}

pub(crate) fn command(explicit: Option<&str>, launcher: &[String]) -> io::Result<Vec<String>> {
    let mut words = if let Some(text) = explicit {
        crate::startup::parse_program_command(text)?
    } else {
        let program = launcher
            .first()
            .ok_or_else(|| io::Error::other("Launcher not configured"))?;
        let program = match Path::new(program).file_name().and_then(|s| s.to_str()) {
            Some("fuzzel" | "wofi") => program.clone(),
            _ => return Err(io::Error::other("Set window_picker for a custom launcher")),
        };
        vec![program, "--dmenu".into()]
    };
    // No app-title cache: these are not application search history.
    match Path::new(&words[0]).file_name().and_then(|s| s.to_str()) {
        Some("fuzzel") => words.push("--cache=/dev/null".into()),
        Some("wofi") => words.push("--cache-file=/dev/null".into()),
        _ => {}
    }
    Ok(words)
}

fn anonymous_file() -> io::Result<File> {
    let fd = unsafe {
        libc::memfd_create(
            c"viwm-picker".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

pub(crate) fn streams(entries: &[Entry]) -> io::Result<(File, File)> {
    streams_for_rows(entries.iter().map(|entry| entry.row.as_str()))
}

pub(crate) fn streams_for_rows<'a>(
    rows: impl IntoIterator<Item = &'a str>,
) -> io::Result<(File, File)> {
    let mut input = anonymous_file()?;
    for row in rows {
        writeln!(input, "{row}")?;
    }
    input.seek(SeekFrom::Start(0))?;
    let output = anonymous_file()?;
    output.set_len(MAX_RESPONSE)?;
    // stdout can overwrite its fixed-size file, but cannot grow it.
    // Therefore even a misbehaving picker cannot allocate unbounded memory.
    let result = unsafe {
        libc::fcntl(
            output.as_raw_fd(),
            libc::F_ADD_SEALS,
            libc::F_SEAL_GROW | libc::F_SEAL_SHRINK,
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((input, output))
}

fn selected_row(response: &str) -> Option<&str> {
    let row = response.strip_suffix('\n')?;
    if row.is_empty() || row.contains(['\n', '\r', '\0']) {
        return None;
    }
    Some(row)
}

fn read_row(output: &mut File) -> io::Result<Option<String>> {
    let length = output.stream_position()?;
    if length == 0 || length > MAX_RESPONSE {
        return Ok(None);
    }
    output.seek(SeekFrom::Start(0))?;
    let mut response = String::new();
    if output.take(length).read_to_string(&mut response).is_err() {
        return Ok(None);
    }
    Ok(selected_row(&response).map(str::to_owned))
}

pub(crate) fn completion(output: &mut File, rows: &[String]) -> io::Result<Option<String>> {
    Ok(read_row(output)?.filter(|row| rows.contains(row)))
}

pub(crate) fn selection(output: &mut File, entries: &[Entry]) -> io::Result<Option<WlSurface>> {
    let Some(row) = read_row(output)? else {
        return Ok(None);
    };
    Ok(entries
        .iter()
        .find(|entry| entry.row == row)
        .map(|entry| entry.surface.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_command_uses_dmenu_without_app_launch_arguments() {
        assert_eq!(
            command(
                None,
                &["/usr/bin/wofi".into(), "--show".into(), "drun".into()]
            )
            .unwrap(),
            ["/usr/bin/wofi", "--dmenu", "--cache-file=/dev/null"]
        );
        assert_eq!(
            command(None, &["fuzzel".into()]).unwrap(),
            ["fuzzel", "--dmenu", "--cache=/dev/null"]
        );
        assert_eq!(
            command(Some("custom-picker 'one two'"), &["wofi".into()]).unwrap(),
            ["custom-picker", "one two"]
        );
        assert!(command(None, &["custom".into()]).is_err());
        assert!(command(None, &[]).is_err());
    }

    #[test]
    fn selected_rows_are_exact_and_duplicate_titles_have_unique_ids() {
        assert_ne!(
            row(1, 1, 1, false, "same", "app"),
            row(2, 1, 1, false, "same", "app")
        );
        assert_eq!(
            selected_row("#1 [1:1]  日本語😀 (app)\n"),
            Some("#1 [1:1]  日本語😀 (app)")
        );
        for invalid in ["", "arbitrary", "\n", "line\nextra\n", "nul\0\n"] {
            assert!(selected_row(invalid).is_none());
        }
        assert_eq!(app_label("a\0\nb"), "a  b");
    }

    #[test]
    fn picker_stdout_cannot_grow() {
        let (_, mut out) = streams(&[]).unwrap();
        out.seek(SeekFrom::End(0)).unwrap();
        assert!(out.write_all(b"x").is_err());
    }
}
