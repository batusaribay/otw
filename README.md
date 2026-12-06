# otw

A Rust CLI for OverTheWire games

![otw in a terminal](preview.png)

## Why this exists

The OverTheWire pages are a website: game lists, level tasks, and rules are
spread across HTML pages, with source files hidden behind a JavaScript call.
This tool puts the whole path in the terminal, offline when needed, and in plain
text that pipes and searches.

## How it works

`overthewire.org/games.json` provides the game list, level counts, SSH hosts,
and ports, including games with special level numbering. Game names are
case-insensitive, and levels accept `4`, `bandit4`, `level4`, or `l4`. Game,
level, and rules pages are downloaded on demand, parsed as HTML, and rendered as
width-aware plain text. Headings, lists, and code blocks stay readable without
decorative markers. Some pages load their source with a `renderCode("...")`
call; those files are fetched too and shown inline, so Vortex and Semtex source
is present. `otw walkthrough` reads [MayADevBe](https://mayadevbe.me/)
walkthroughs. `otw pass` saves passwords in `~/.config/otw/credentials.toml`
with mode 0600 on Unix, and `--password-stdin` keeps them out of shell history.

Pages are cached under the platform cache directory: `$XDG_CACHE_HOME/otw`
(usually `~/.cache/otw`) on Linux, `~/Library/Caches/otw` on macOS, and
`%LOCALAPPDATA%\otw` on Windows. Level pages last a week and the manifest six
hours, and stale copies are used when the network is unavailable. Nothing is
bundled, so `--offline` needs `otw cache fetch --all` first. Search walks every
level page, matches case-insensitively, and prints a snippet around the first
hit in each level. Output is plain text, and every command that makes
sense as data has a `--json` form. Output goes to stdout by default. On a
terminal it opens in `$PAGER`, or less when it is unset; `--no-pager` keeps
stdout plain, and `NO_PAGER` disables paging for a session. `--slow` prints at
1200 characters per minute. `--no-wrap` behaves like `--width 0` and keeps prose
as authored. `--speak` reads `info`, `level`, `walkthrough`, `page`, and `rules`
aloud through a local Piper voice (`en_GB-jenny_dioco-medium` by default); it
cannot be combined with `--slow`, `--links`, or `--json`.

## Usage

```text
otw [OPTIONS] [COMMAND]

Commands:
  games        List every game and its server
  info         Show a game's overview and beginner notes
  level        Show the task for the level you are logged in as
  walkthrough  Read a walkthrough from mayadevbe.me
  pass         Save, list, or remove level passwords
  search       Search the notes of every level
  start        Show the suggested order for playing the games
  rules        Show the game rules
  page         Render any page from overthewire.org
  cache        Inspect or manage the local page cache

Options:
      --offline       Use only locally cached pages; never touch the network
      --refresh       Re-download pages instead of using the cache
      --links         Show link URLs after link text
  -w, --width <COLS>  Wrap output at COLS columns (0 disables wrapping)
      --no-wrap       Do not wrap prose to the terminal width
      --no-pager      Print to stdout instead of the pager
      --slow          Print output at 1200 characters per minute
      --speak         Read the text aloud with Piper
  -h, --help          Print help
  -V, --version       Print version
```

```bash
otw games
otw level bandit 3
otw level bandit 3 --speak
otw walkthrough bandit 3
otw walkthrough bandit 3 --url
printf 'password\n' | otw pass bandit 3 --password-stdin
otw pass bandit --json
otw start --json
otw search cron --game bandit
otw --offline level bandit 30
otw cache fetch --all
```

## Config

`~/.config/otw/config.toml`

```toml
# Output width in columns. 0 disables wrapping.
# width = 100

# Set to false to disable wrapping without changing the width.
# wrap = false
```

## Installation

**Requirements:** Rust 1.88+, `git`, and a C toolchain for the TLS library.
`--speak` also needs
[Piper 1.9+ with an English voice](https://github.com/batusaribay/tools#speech-setup).

```bash
cargo install --git https://github.com/batusaribay/otw.git --locked
```

## License

This project is licensed under the [MIT License](LICENSE).
