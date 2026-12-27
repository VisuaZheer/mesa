mod path;
mod time;
mod wire;

use std::{
    env, fs,
    io::{self, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use base64::Engine;
use serde_json::{Value, json};
use wire::{
    Action, Endpoint, Hit, MAX_HITS, MAX_REPLY, MAX_REQUEST, Query, Request, Results, VERSION,
};

const HELP: &str =
    "seek <what it shows or says>    photos, videos (with the moment) and documents, by content
seek -n <name>                  by file name. With Arke, the whole PC and its filters
  -k seen|image|video|doc       only this kind. seen = photos and videos. With -n also folder
  -in <folder>                  only below this folder
  -since 2026-11  -until 2026-12-24   by date modified
  -c 10                         how many
  -like <photo or video>        looks like this one (alone, or with words)
  -sheet <out.jpg>              also write one numbered picture of the finds
  -each                         show lookalikes and copies on their own lines
  -all                          include program folders (AppData, node_modules, .folders)
  -json    -status    -version    -h
  -path add|remove              add or remove this program's folder in your PATH";
const ANSWER_TIME: Duration = Duration::from_secs(30);
const NO_ANSWER: &str = "Mesa did not answer within 30 seconds. seek needs Mesa Light: https://github.com/VisuaZheer/mesa";
const FEATURE: &str =
    "This Mesa does not answer seek. Get Mesa Light at https://github.com/VisuaZheer/mesa";

#[derive(Default)]
struct Options {
    query: Query,
    sheet: Option<PathBuf>,
    json: bool,
    status: bool,
    help: bool,
    version: bool,
    path: Option<bool>,
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        query: Query {
            count: 10,
            ..Query::default()
        },
        ..Options::default()
    };
    let mut words = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let opt = arg.trim_start_matches('-').to_ascii_lowercase();
        if !arg.starts_with('-') || arg == "-" {
            words.push(arg);
            continue;
        }
        let mut value = || {
            args.next()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("{arg} needs a value"))
        };
        match opt.as_str() {
            "k" | "kind" => {
                let kind = value()?.to_ascii_lowercase();
                options.query.kind = Some(
                    match kind.trim_end_matches('s') {
                        "seen" => "seen",
                        "photo" | "picture" | "image" => "image",
                        "video" => "video",
                        "doc" | "document" => "doc",
                        "folder" => "folder",
                        _ => return Err("-k is seen, image, video, doc or folder".into()),
                    }
                    .into(),
                );
            }
            "in" => options.query.folder = Some(absolute(value()?)?),
            "since" => options.query.from = Some(date(&value()?, false)?),
            "until" => options.query.to = Some(date(&value()?, true)?),
            "c" | "count" => {
                options.query.count = value()?
                    .parse::<i64>()
                    .map_err(|_| "-c needs a number")?
                    .clamp(1, MAX_HITS as i64) as usize
            }
            "like" => options.query.like = Some(absolute(value()?)?),
            "sheet" => options.sheet = Some(absolute(value()?)?),
            "n" | "name" => options.query.names = true,
            "all" => options.query.all = true,
            "each" => options.query.each = true,
            "json" => options.json = true,
            "status" => options.status = true,
            "h" | "help" => options.help = true,
            "version" => options.version = true,
            "path" => {
                options.path = Some(match value()?.as_str() {
                    "add" => true,
                    "remove" => false,
                    _ => return Err("Use -path add or -path remove".into()),
                })
            }
            "" if arg == "--" => {
                words.extend(args);
                break;
            }
            _ => return Err(format!("Unknown option {arg}\n{HELP}")),
        }
    }
    options.query.text = words.join(" ").trim().to_owned();
    if options.query.kind.as_deref() == Some("folder") && !options.query.names {
        return Err("Folders are found by name: seek -n <name> -k folder".into());
    }
    if options.query.names && options.query.like.is_some() {
        return Err("-like searches indexed contents. Use it without -n".into());
    }
    if options.query.names
        && options.query.text.is_empty()
        && options.query.from.is_none()
        && options.query.to.is_none()
        && matches!(options.query.kind.as_deref(), None | Some("folder"))
    {
        return Err("What name? seek -n <name>".into());
    }
    Ok(options)
}

fn absolute(path: String) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|e| e.to_string())
}

fn date(text: &str, until: bool) -> Result<i64, String> {
    let invalid = || {
        format!(
            "-{} is a date: 2026, 2026-11 or 2026-11-05",
            if until { "until" } else { "since" }
        )
    };
    let parts = text
        .split('-')
        .map(str::parse::<u16>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| invalid())?;
    if parts.is_empty() || parts.len() > 3 || !(1601..=9998).contains(&parts[0]) {
        return Err(invalid());
    }
    let mut year = parts[0];
    let mut month = parts.get(1).copied().unwrap_or(if until { 12 } else { 1 });
    let length = match month {
        4 | 6 | 9 | 11 => 30,
        2 => {
            if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) {
                29
            } else {
                28
            }
        }
        1..=12 => 31,
        _ => return Err(invalid()),
    };
    let mut day = parts
        .get(2)
        .copied()
        .unwrap_or(if until { length } else { 1 });
    if !(1..=length).contains(&day) {
        return Err(invalid());
    }
    if until {
        day += 1;
        if day > length {
            day = 1;
            month += 1;
            if month == 13 {
                month = 1;
                year += 1;
            }
        }
    }
    time::local_midnight(year, month, day).ok_or_else(invalid)
}

fn local_app() -> Option<PathBuf> {
    env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

fn installed_arke() -> Option<PathBuf> {
    let arke = local_app()?.join("Programs").join("Arke").join("arke.exe");
    arke.is_file().then_some(arke)
}

fn mesa_exe(bin: &Path) -> Option<PathBuf> {
    bin.parent()
        .map(|folder| folder.join("mesa-app.exe"))
        .into_iter()
        .chain(env::var_os("MESA_EXE").map(PathBuf::from))
        .chain(local_app().map(|dir| dir.join("Mesa").join("mesa-app.exe")))
        .find(|exe| exe.is_file())
}

fn data_dir(exe: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = env::var_os("MESA_DATA_DIR").filter(|dir| !dir.is_empty()) {
        return Some(dir.into());
    }
    if cfg!(windows)
        && let Some(folder) = exe.and_then(Path::parent)
        && folder.join("portable").is_file()
    {
        return Some(folder.join("data"));
    }
    env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("com.mesa.desktop"))
}

fn endpoint(file: &Path) -> Option<(Endpoint, TcpStream)> {
    let mut bytes = Vec::new();
    fs::File::open(file)
        .ok()?
        .take(4097)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 4096 {
        return None;
    }
    let endpoint: Endpoint = serde_json::from_slice(&bytes).ok()?;
    if endpoint.v != VERSION || endpoint.key.len() != 64 {
        return None;
    }
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, endpoint.port));
    let stream = TcpStream::connect_timeout(&address, Duration::from_millis(300)).ok()?;
    Some((endpoint, stream))
}

#[cfg(windows)]
fn background(exe: &Path) -> io::Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            BELOW_NORMAL_PRIORITY_CLASS, CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP,
            CreateProcessW, DETACHED_PROCESS, PROCESS_INFORMATION, STARTUPINFOW,
        },
    };

    let path: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let start = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..STARTUPINFOW::default()
    };
    let launch = |flags| {
        let mut command: Vec<u16> = ['"' as u16]
            .into_iter()
            .chain(exe.as_os_str().encode_wide())
            .chain("\" --background".encode_utf16())
            .chain([0])
            .collect();
        let mut process = PROCESS_INFORMATION::default();
        // In particular, leave behind the pipes used by programs capturing seek's output.
        let started = unsafe {
            CreateProcessW(
                path.as_ptr(),
                command.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                flags,
                ptr::null(),
                ptr::null(),
                &start,
                &mut process,
            )
        };
        if started == 0 {
            return Err(io::Error::last_os_error());
        }
        unsafe {
            CloseHandle(process.hThread);
            CloseHandle(process.hProcess);
        }
        Ok(())
    };
    let detached = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | BELOW_NORMAL_PRIORITY_CLASS;
    launch(detached | CREATE_BREAKAWAY_FROM_JOB).or_else(|error| {
        if error.raw_os_error() == Some(5) {
            launch(detached)
        } else {
            Err(error)
        }
    })
}

#[cfg(not(windows))]
fn background(exe: &Path) -> io::Result<()> {
    Command::new(exe)
        .arg("--background")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

fn ask(bin: &Path, action: Action) -> Result<Value, String> {
    let exe = mesa_exe(bin);
    let data = data_dir(exe.as_deref()).ok_or("Could not find Mesa's data folder")?;
    let deadline = Instant::now() + ANSWER_TIME;
    let endpoint_path = data.join("seek.json");
    let (endpoint, mut stream) = match endpoint(&endpoint_path) {
        Some(connection) => connection,
        None => {
            let exe = exe.ok_or(FEATURE)?;
            background(&exe).map_err(|e| format!("Could not start Mesa: {e}"))?;
            loop {
                if let Some(connection) = endpoint(&endpoint_path) {
                    break connection;
                }
                if Instant::now() >= deadline {
                    return Err(NO_ANSWER.into());
                }
                thread::sleep(Duration::from_millis(150));
            }
        }
    };
    let mut bytes = serde_json::to_vec(&Request {
        v: VERSION,
        key: endpoint.key,
        action,
    })
    .map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    if bytes.len() > MAX_REQUEST {
        return Err("Search request is too large".into());
    }
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&bytes)
        .map_err(|e| format!("Mesa did not accept the request: {e}"))?;
    let bytes = read_reply(&stream, deadline)?;
    let reply: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid reply from Mesa: {e}"))?;
    if reply["v"].as_u64() != Some(u64::from(VERSION)) {
        return Err("Unsupported seek protocol version".into());
    }
    if let Some(error) = reply["error"].as_str() {
        return Err(error.to_owned());
    }
    Ok(reply)
}

fn read_reply(stream: &TcpStream, deadline: Instant) -> Result<Vec<u8>, String> {
    struct Until<'a>(&'a TcpStream, Instant);
    impl Read for Until<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let limit = self.1.saturating_duration_since(Instant::now());
            if limit.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.0.set_read_timeout(Some(limit))?;
            self.0.read(buf)
        }
    }
    wire::line(BufReader::new(Until(stream, deadline)), MAX_REPLY).map_err(|e| {
        if matches!(
            e.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ) {
            NO_ANSWER.into()
        } else {
            format!("Mesa did not answer seek: {e}")
        }
    })
}

fn arke(arke: &Path, request: &Value, deadline: Instant) -> Result<Value, String> {
    let mut command = Command::new(arke);
    command
        .args(["--api", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command
        .spawn()
        .map_err(|e| format!("Could not start Arke: {e}"))?;
    let mut input = child.stdin.take().ok_or("Arke did not open its input")?;
    let mut output = child.stdout.take().ok_or("Arke did not open its output")?;
    let request = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    thread::spawn(move || {
        let result = (|| {
            input.write_all(&request)?;
            drop(input);
            let mut bytes = Vec::new();
            (&mut output)
                .take(MAX_REPLY as u64 + 1)
                .read_to_end(&mut bytes)?;
            Ok::<_, io::Error>(bytes)
        })();
        let _ = tx.send(result);
    });
    let result = match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(result) => result.map_err(|e| format!("Arke did not answer: {e}")),
        Err(_) => Err("Arke did not answer in 30 seconds".into()),
    };
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    serde_json::from_slice(&result?).map_err(|_| "Arke gave no answer".into())
}

fn arke_date(ms: i64, until: bool) -> Option<String> {
    #[cfg(windows)]
    return time::local_label(if until { ms - 1 } else { ms }).map(|date| date[..10].into());
    #[cfg(not(windows))]
    {
        let _ = (ms, until);
        None
    }
}

fn arke_search(exe: &Path, query: &Query) -> Result<Results, String> {
    let mut text = query.text.clone();
    match query.kind.as_deref() {
        Some("seen") => text.push_str(" type:image;video"),
        Some("image") => text.push_str(" type:image"),
        Some("video") => text.push_str(" type:video"),
        Some("doc") => text.push_str(" type:document"),
        _ => {}
    }
    if query.from.is_some() || query.to.is_some() {
        let from = query
            .from
            .and_then(|ms| arke_date(ms, false))
            .unwrap_or_else(|| "1980-01-01".into());
        let to = query
            .to
            .and_then(|ms| arke_date(ms, true))
            .unwrap_or_else(|| "2100-01-01".into());
        text.push_str(&format!(" dm:{from}..{to}"));
    }
    if text.trim().is_empty() {
        return Err("What name? seek -n <name>".into());
    }
    let mut request = json!({
        "v": VERSION, "cmd": "search", "query": text.trim(),
        "limit": if query.all { query.count } else { MAX_HITS },
    });
    if let Some(folder) = &query.folder {
        request["path"] = json!(folder);
    }
    if query.kind.as_deref() == Some("folder") {
        request["kind"] = "folder".into();
    }
    let deadline = Instant::now() + ANSWER_TIME;
    let mut reply = arke(exe, &request, deadline)?;
    if reply["error"]["code"].as_str() == Some("unavailable") {
        background(exe).map_err(|e| format!("Could not start Arke: {e}"))?;
        let end = deadline.min(Instant::now() + Duration::from_secs(20));
        while Instant::now() < end && reply["error"]["code"].as_str() == Some("unavailable") {
            thread::sleep(Duration::from_millis(150));
            reply = arke(exe, &request, deadline)?;
        }
    }
    if let Some(error) = reply["error"]["message"].as_str() {
        return Err(format!("Arke: {error}"));
    }
    let hits = reply["hits"].as_array().ok_or("Invalid reply from Arke")?;
    let mut results = Results::default();
    let mut hidden = 0;
    for item in hits {
        let Some(path) = item["path"].as_str() else {
            continue;
        };
        let folder = item["is_dir"].as_bool().unwrap_or_default();
        if !query.all && arke_hidden(path, query.folder.as_deref(), folder) {
            hidden += 1;
            continue;
        }
        results.found += 1;
        if results.hits.len() < query.count {
            results.hits.push(Hit {
                path: if folder {
                    format!("{}\\", path.trim_end_matches('\\'))
                } else {
                    path.into()
                },
                kind: arke_kind(path, folder).into(),
                size: item["size"].as_u64(),
                ms: item["ms"].as_u64(),
                page: item["page"].as_u64().filter(|&page| page > 0),
                at: item["at"].as_str().map(str::to_owned),
                ..Hit::default()
            });
        }
    }
    if query.all {
        results.found = reply["total"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(results.found);
    }
    if hidden > 0 {
        results
            .notes
            .push(format!("{hidden} more in program folders: -all"));
    }
    if !query.all && reply["more"].as_bool() == Some(true) {
        results
            .notes
            .push("More name matches may be available with -all".into());
    }
    Ok(results)
}

fn arke_hidden(path: &str, inside: Option<&Path>, folder: bool) -> bool {
    wire::program_path(path, inside, folder)
        || (!folder
            && path
                .rsplit(['\\', '/'])
                .next()
                .is_some_and(|name| name.starts_with('.'))
            && inside.is_none_or(|root| {
                !root
                    .to_string_lossy()
                    .split(['\\', '/'])
                    .any(|part| part.starts_with('.'))
            }))
}

fn arke_kind(path: &str, folder: bool) -> &'static str {
    if folder {
        return "folder";
    }
    let ext = Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "avif" | "bmp" | "tiff" | "tif"
        | "dng" | "nef" | "arw" | "cr2" | "cr3" | "svg" => "image",
        "mp4" | "mov" | "mkv" | "mxf" | "avi" | "webm" | "m4v" | "mts" | "r3d" => "video",
        "pdf" | "doc" | "docx" | "odt" | "rtf" | "txt" | "md" | "ppt" | "pptx" | "xls" | "xlsx" => {
            "doc"
        }
        "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus" => "audio",
        _ => "file",
    }
}

fn show(results: &Results, numbered: bool) -> String {
    let mut out = String::new();
    if results.guesses {
        out.push_str("Nothing clearly matches. The nearest:\n");
    }
    let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
    for (at, hit) in results.hits.iter().enumerate() {
        let name = hit.path.trim_end_matches(['\\', '/']);
        let (folder, name) = name.rsplit_once(['\\', '/']).unwrap_or(("", name));
        let mut line = if numbered {
            format!("{} {name}", at + 1)
        } else {
            name.into()
        };
        if hit.kind == "folder" {
            line.push('\\');
        }
        if let Some(at) = hit.at.clone().or_else(|| hit.ms.map(wire::clock)) {
            line.push_str(&format!(" @{at}"));
        }
        if let Some(copies) = hit.copies {
            line.push_str(&format!(" (+{copies} alike)"));
        }
        if let Some((_, lines)) = groups.iter_mut().find(|(there, _)| *there == folder) {
            lines.push(line);
        } else {
            groups.push((folder, vec![line]));
        }
    }
    for (folder, lines) in groups {
        out.push_str(&format!("{folder}\\\n"));
        for line in lines {
            out.push_str(&format!(" {line}\n"));
        }
    }
    let mut notes = Vec::new();
    let count = results.hits.len();
    if count == 0 {
        notes.push("Nothing found".into());
    }
    if count > 0 && count < results.found && !results.guesses {
        notes.push(format!(
            "{count} of {}; more: -c {}",
            results.found,
            (count * 4).min(MAX_HITS)
        ));
    }
    notes.extend(results.notes.iter().cloned());
    if !notes.is_empty() {
        out.push_str(&format!("[{}]\n", notes.join(". ")));
    }
    out
}

fn save_sheet(path: &Path, reply: &Value) -> Result<(), String> {
    let encoded = reply["sheet"].as_str().ok_or("Mesa did not send a sheet")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| "Mesa sent an invalid sheet")?;
    fs::write(path, bytes).map_err(|e| format!("Could not write {}: {e}", path.display()))
}

fn emit(args: std::fmt::Arguments<'_>) -> Result<(), String> {
    let mut output = io::stdout().lock();
    match output.write_fmt(args).and_then(|_| output.flush()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

fn mesa_search(bin: &Path, query: Query) -> Result<Results, String> {
    serde_json::from_value(ask(bin, Action::Search(query))?).map_err(|e| e.to_string())
}

fn names_with_fallback(
    arke: &Path,
    query: Query,
    mesa: impl FnOnce(Query) -> Result<Results, String>,
) -> Result<Results, String> {
    match arke_search(arke, &query) {
        Ok(results) => Ok(results),
        Err(error) => {
            let note = format!("By name from Mesa, Arke could not be searched: {error}");
            let mut results =
                mesa(query).map_err(|e| format!("{note}. Mesa name search also failed: {e}"))?;
            results.notes.insert(0, note);
            Ok(results)
        }
    }
}

fn run(options: Options) -> Result<bool, String> {
    let query = options.query;
    if options.help {
        emit(format_args!("{HELP}\n"))?;
        return Ok(true);
    }
    if options.version {
        if options.json {
            emit(format_args!(
                "{}\n",
                json!({"v": VERSION, "version": env!("CARGO_PKG_VERSION")})
            ))?;
        } else {
            emit(format_args!("seek {}\n", env!("CARGO_PKG_VERSION")))?;
        }
        return Ok(true);
    }
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let bin = exe
        .parent()
        .ok_or("Could not find the folder containing seek")?;
    if let Some(add) = options.path {
        let note = path::change(bin, add)?;
        if options.json {
            emit(format_args!("{}\n", json!({"v": VERSION, "text": note})))?;
        } else {
            emit(format_args!("{note}\n"))?;
        }
        return Ok(true);
    }
    let arke = installed_arke();
    if options.status {
        let status = ask(bin, Action::Status)?;
        if options.json {
            emit(format_args!("{status}\n"))?;
        } else {
            let text = status["text"].as_str().ok_or("Invalid status from Mesa")?;
            let names = if arke.is_some() {
                "Names (Arke): the whole PC, live"
            } else {
                "Names (Mesa): indexed folders only"
            };
            emit(format_args!("{text}\n{names}\n"))?;
        }
        return Ok(true);
    }
    if query.text.is_empty()
        && query.like.is_none()
        && !query.names
        && query.kind.is_none()
        && query.from.is_none()
        && query.to.is_none()
        && query.folder.is_none()
    {
        emit(format_args!("{HELP}\n"))?;
        return Ok(true);
    }
    if let Some(folder) = &query.folder
        && !folder.is_dir()
    {
        return Err(format!("No such folder: {}", folder.display()));
    }
    let mut results = if let Some(arke) = arke.filter(|_| query.names) {
        names_with_fallback(&arke, query, |query| mesa_search(bin, query))?
    } else {
        mesa_search(bin, query)?
    };
    if let Some(out) = &options.sheet
        && !results.hits.is_empty()
    {
        let items = results
            .hits
            .iter()
            .take(wire::MAX_TILES)
            .map(wire::SheetItem::from)
            .collect();
        let sheet = ask(bin, Action::Sheet { items })?;
        save_sheet(out, &sheet)?;
        if let Some(note) = sheet["note"].as_str() {
            results.notes.push(note.to_owned());
        }
    }
    if options.json {
        let mut value = serde_json::to_value(&results).map_err(|e| e.to_string())?;
        value["v"] = VERSION.into();
        emit(format_args!("{value}\n"))?;
    } else {
        emit(format_args!("{}", show(&results, options.sheet.is_some())))?;
    }
    Ok(!results.hits.is_empty())
}

fn fail(json_output: bool, error: &str, code: u8) -> ExitCode {
    if json_output {
        let _ = emit(format_args!(
            "{}\n",
            json!({ "v": VERSION, "error": error })
        ));
    } else {
        let _ = writeln!(io::stderr().lock(), "{error}");
    }
    ExitCode::from(code)
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let json_output = args
        .iter()
        .any(|a| a.starts_with('-') && a.trim_start_matches('-').eq_ignore_ascii_case("json"));
    match parse(args) {
        Err(error) => fail(json_output, &error, 2),
        Ok(options) => {
            let json_output = options.json;
            match run(options) {
                Ok(found) => ExitCode::from(u8::from(!found)),
                Err(error) => fail(json_output, &error, 1),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_mesa_answer_reports_the_timeout() {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let _server = listener.accept().unwrap();
        assert_eq!(
            read_reply(&stream, Instant::now() + Duration::from_millis(20)).unwrap_err(),
            NO_ANSWER
        );
    }

    #[test]
    fn missing_arke_uses_mesa_names() {
        let query = Query {
            text: "invoice".into(),
            names: true,
            count: 10,
            ..Query::default()
        };
        let results = names_with_fallback(Path::new("nonexistent-arke.exe"), query, |query| {
            assert_eq!(query.text, "invoice");
            assert!(query.names);
            Ok(Results {
                found: 1,
                ..Results::default()
            })
        })
        .unwrap();
        assert_eq!(results.found, 1);
        assert!(results.notes[0].starts_with("By name from Mesa, Arke could not be searched:"));
    }

    #[test]
    fn options_preserve_aliases_and_reject_misuse() {
        let parse_words = |words: &str| parse(words.split_whitespace().map(str::to_owned));
        let options = parse_words("a bird --kind pictures -c 4500 -json").unwrap();
        assert_eq!(options.query.text, "a bird");
        assert_eq!(options.query.kind.as_deref(), Some("image"));
        assert_eq!(options.query.count, 1000);
        assert!(options.json);
        for bad in [
            "-k",
            "-bad",
            "-k folder",
            "-n -like sample.png",
            "-c ten",
            "-path something",
        ] {
            assert!(parse_words(bad).is_err(), "{bad}");
        }
        assert_eq!(parse_words("-n -- -start").unwrap().query.text, "-start");
    }

    #[test]
    fn dates_use_whole_days() {
        assert_eq!(date("2024-02", true), date("2024-03-01", false));
        assert_eq!(date("2024-02-29", true), date("2024-03", false));
        assert_eq!(date("2024", true), date("2025", false));
        assert!(date("2026-02-29", false).is_err());
        assert!(date("2026-13", false).is_err());
        assert!(date("2026-12-01-1", false).is_err());
    }

    #[test]
    fn arke_hides_dot_files_unless_the_search_is_inside_a_dot_folder() {
        assert!(arke_hidden("C:/work/.cache.json", None, false));
        assert!(!arke_hidden(
            "C:/work/.box/.cache.json",
            Some(Path::new("C:/work/.box")),
            false
        ));
    }

    #[test]
    fn shows_a_number_and_a_moment() {
        let results = Results {
            hits: vec![Hit {
                path: "C:\\folder\\movie.mp4".into(),
                kind: "video".into(),
                at: Some(wire::clock(61_000)),
                copies: Some(2),
                ..Hit::default()
            }],
            guesses: true,
            ..Results::default()
        };
        assert_eq!(
            show(&results, true),
            "Nothing clearly matches. The nearest:\nC:\\folder\\\n 1 movie.mp4 @1:01 (+2 alike)\n"
        );
        assert_eq!(show(&Results::default(), false), "[Nothing found]\n");
    }
}
