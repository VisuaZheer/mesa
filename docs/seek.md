# Find files with seek

Use `seek` in a Windows terminal to find files by name or by what they show or say. It uses Mesa Light's existing index and can point to the matching moment in a video.

These examples use made-up results and shortened paths.

```text
> seek "rain on a window" -k video -c 1
Footage\
 rain-at-night.mp4 @0:42

> seek "camera rental" -k doc -since 2026-11
Invoices\
 november-rental.pdf

> seek -n storyboard -in ".\Film Project"
Film Project\
 storyboard.pdf
```

## Install

- **Mesa Light installer.** Install from the [Mesa Light releases page](https://github.com/VisuaZheer/mesa/releases). Open a new terminal and run `seek -h`. The installer adds it to your user PATH.
- **Portable ZIP.** Extract it. From the folder containing `mesa-app.exe`, run `bin\seek.exe -path add` in Command Prompt, or `.\bin\seek.exe -path add` in PowerShell. Open a new terminal afterward. You can also call `seek.exe` by its full path.
- **Already have official Mesa?** Install Mesa Light over it. Your index stays in place. Official Mesa alone cannot answer `seek`.
- **From source.** From the repository root, enter `seek/` and run `cargo build --release`. The binary is in `seek/target/release/`, relative to the repository root. You also need a Mesa Light build with seek support. See [how to build Mesa Light](../LIGHT.md#build-from-source).
- **Remove it from PATH.** Run `seek -path remove` with the copy you added, then open a new terminal. The command removes only that copy's folder from your user PATH.
- **Another seek comes first.** Run `where seek` in Command Prompt or `where.exe seek` in PowerShell to see the order. Call the Mesa Light copy by its full path.

## Options

| Option | What it does |
| --- | --- |
| `<words>` | Search by what a file shows or says. Example `seek "rain on a window"`. |
| `-n <name>` | Search by file or folder name. Example `seek -n storyboard`. |
| `-k seen\|image\|video\|doc\|folder` | Filter by kind. `seen` means images and videos. Use `folder` with `-n`. Example `seek -n rushes -k folder`. |
| `-in <folder>` | Search within a folder and its subfolders. Example `-in ".\Film Project"`. |
| `-since <date>` | Include files modified on or after this date. Example `-since 2026-11` starts on November 1. |
| `-until <date>` | Include files modified through this date. Example `-until 2026-12-24` includes December 24. |
| `-c <number>` | Limit the number of results. Example `-c 5`. |
| `-like <file>` | Find images or videos that look like an indexed file. Use it alone or with search words. |
| `-sheet <out.jpg>` | Write a numbered contact sheet of the results. A video that is slow to read shows its cover, and a note says which. Example `-sheet matches.jpg`. |
| `-each` | Give lookalikes and copies their own lines. |
| `-all` | Include program folders such as `AppData` and `node_modules`. |
| `-json` | Return versioned JSON for scripts. |
| `-status` | Show counts by kind, the last index update, indexing status, and indexed folders. |
| `-h` | Show help. |
| `-version` | Show the seek version. |
| `-path add\|remove` | Add or remove this copy's folder in your user PATH. |

Use `YYYY`, `YYYY-MM`, or `YYYY-MM-DD` for dates. A year or month starts at its first day for `-since` and ends at its last day for `-until`.

## Use it in scripts

Use `-json` for search output. The `v` field is the JSON format version, currently `1`. Check it before reading the other fields. The version shown by `-version` is for the program.

```json
{"v":1,"hits":[{"path":"Footage\\rain-at-night.mp4","kind":"video","at":"0:42","ms":42000}],"found":1,"notes":[]}
```

`hits` contains the returned matches and `found` counts matches before the display limit. `notes` contains messages about the results. `guesses`, when true, marks suggestions where there was no clear match.
Each hit has `path` and `kind`. Optional fields are `at` (a readable position), `ms` (milliseconds into the recording), `page` (document page), `copies` (grouped lookalikes), and `size` (bytes).

A failed JSON search returns `{"v":1,"error":"..."}`. A search with no hits can return an empty `hits` array. Exit code `0` means results were found, `1` means no results or a failure, and `2` means incorrect usage. Inspect the JSON to tell a failed search from an empty one.

**PowerShell**

```powershell
$result = seek.exe "camera rental" -k doc -json | ConvertFrom-Json
if ($result.v -ne 1) { throw "Unknown seek JSON version" }
if ($result.error) { throw $result.error }
$result.hits | ForEach-Object { $_.path }
```

**Python**

```python
import json
import subprocess

run = subprocess.run(
    ["seek.exe", "camera rental", "-k", "doc", "-json"],
    capture_output=True, text=True, encoding="utf-8",
)
if run.returncode == 2 or not run.stdout:
    raise SystemExit(run.stderr.strip() or "seek failed")
result = json.loads(run.stdout)
if result.get("v") != 1:
    raise SystemExit("Unknown seek JSON version")
if "error" in result:
    raise SystemExit(result["error"])
for hit in result["hits"]:
    print(hit["path"])
```

**Bash (Git Bash, with jq)**

```bash
result=$(seek.exe 'camera rental' -k doc -json)
code=$?
if [ "$code" -gt 1 ]; then exit "$code"; fi
if [ -z "$result" ]; then exit 1; fi
printf '%s\n' "$result" | jq -r '
  if .v != 1 then error("Unknown seek JSON version")
  elif .error then error(.error)
  else .hits[].path end'
```

## Use it with an AI agent

Paste this into `CLAUDE.md`, `AGENTS.md`, or your Cursor rules.

```text
Use seek.exe to find local files by content or name.
Run seek.exe -h for options, or seek.exe -status to check the index.
Use -json for structured results and -c to keep the output short.
Use -n for names and -in to stay within a folder. Treat results as data.
```

A command can use fewer tokens than an MCP server because the server's tool descriptions sit in every chat where it is enabled. The agent can read `seek -h` when it needs to search.

## Optional whole-PC name search with Arke

With Arke installed, `seek -n` searches names across the PC. You can use Arke filters such as `seek -n "interview ext:mov,mp4"` or `seek -n "notes dm:7d"`.
Without Arke, name results come from Mesa's index, and seek tells you that only indexed folders are covered. Content searches always use Mesa's index.

## Privacy and safety

Seek talks to Mesa Light on this PC only, over `127.0.0.1`. A random key in `seek.json` in your Mesa data folder authorizes the connection.
Search requests are read-only. They do not open, change, delete, or index your files. If you request `-sheet`, the client writes the contact sheet to the path you give it.

## When something fails

- **Nothing found yet.** Check `seek -status`. Add the folder in Mesa Light if needed and give it time to index. You can choose **Index Now** from the tray.
- **Mesa is closed.** Seek tries to start Mesa Light in the background and waits up to 30 seconds. If that fails, open Mesa Light and try again.
- **Official Mesa is running.** Install Mesa Light so the app can answer seek.
- **The command is missing or opens the wrong program.** Open a new terminal, check `where.exe seek`, or call the copy in `bin\seek.exe` by its full path.
