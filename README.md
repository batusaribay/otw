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
and ports, including games with special level numbering. Game, level, and rules
pages are downloaded on demand, parsed as HTML, and rendered as width-aware
plain text. Headings, lists, and code blocks stay readable without decorative
markers. Some pages load their source with a `renderCode("...")` call; those
files are fetched too and shown inline, so Vortex and Semtex source is present.

Pages are cached under the platform cache directory: `$XDG_CACHE_HOME/otw`
(usually `~/.cache/otw`) on Linux, `~/Library/Caches/otw` on macOS, and
`%LOCALAPPDATA%\otw` on Windows. Level pages last a week and the manifest six
hours, and stale copies are used when the network is unavailable. Search walks
every level page, matches case-insensitively, and prints a snippet around the
first hit in each level. Output is plain text, and every command that makes
sense as data has a `--json` form. Output goes to stdout by default. `--pager`
uses `$PAGER`, or less when it is unset, and `--slow` prints at 1200 characters
per minute. The two flags are mutually exclusive.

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
      --offline       Use only locally cached pages
      --refresh       Re-download pages instead of using the cache
      --links         Show link URLs after link text
  --pager         Page output through $PAGER, or less
      --slow          Print output at 1200 characters per minute
  -w, --width <COLS>  Wrap output at COLS columns (0 disables wrapping)
  -h, --help          Print help
  -V, --version       Print version
```

```bash
otw games
otw level bandit 3
otw walkthrough bandit 3
otw walkthrough bandit 3 --url
printf 'password\n' | otw pass bandit 3 --password-stdin
otw pass bandit --json
otw start --json
otw search cron --game bandit
otw --offline level bandit 30
otw cache fetch --all
```

## Notes

Game names are case-insensitive. Levels accept `4`, `bandit4`, `level4`, or
`l4`. `level` takes the level you are logged in as; with no level it shows
level 0. Usage mistakes exit 2; failed lookups, network errors, and empty
results exit 1.

`otw pass <game> <level>` prompts without echoing and saves a password for
`otw level` to print. `--password-stdin` reads it from stdin for scripts;
passing the password as an argument still works but prints a warning, because
arguments are visible in shell history and process lists. `otw pass <game>`
lists saved levels, `--remove` deletes one, and `--json` returns the result.

## Walkthroughs

`otw walkthrough <game> <level>` reads a level walkthrough from
[MayADevBe](https://mayadevbe.me/) in the terminal. It uses the same level as
`otw level`, so `otw walkthrough bandit 2` explains the task shown by
`otw level bandit 2`.

Coverage follows the blog, not the game. Bandit, Krypton, Leviathan, and Natas
are supported, and Natas is still being written. A level the author has not
published yet prints the source URL and exits 1. `--url` prints the link
without fetching or reading the cache, and `--json` returns the rendered text.
Pages are cached for a week, so a walkthrough read once works with `--offline`,
and `otw cache fetch` downloads the published walkthroughs for the games it
fetches.

## Offline

Nothing is bundled. Pages are downloaded the first time you ask for them and
kept in the cache, and `--offline` reads only that cache. To make the site
available offline, run this once while online:

```bash
otw cache fetch --all
```

That caches `games.json`, every game overview, every level page including files
loaded with `renderCode`, the rules page, and every published walkthrough for
Bandit, Krypton, Leviathan, and Natas. `--all` cannot be combined with game
names, and `--json` prints a summary instead of the progress line. A stale page
is used when the network fails; level pages are considered stale after a week
and the manifest after six hours. Arbitrary `otw page` paths are cached only
after you visit them.

## Config

Optional. Reads `~/.config/otw/config.toml` if present, or
`%APPDATA%\otw\config.toml` on Windows. Flags override the file; defaults
apply otherwise.

```toml
# Output width in columns. 0 disables wrapping.
# width = 100
```

Without `--width` or this setting, output wraps at the terminal width, at most
100 columns. When there is no terminal, such as a cron job, it uses 100.

`otw level` also reads `~/.config/otw/credentials.toml`, or
`%APPDATA%\otw\credentials.toml` on Windows, for the passwords it prints:

```toml
[bandit]
0 = "starting password"
3 = "level 3 password"
```

The file holds secrets; keep it private. `otw pass` writes a private temporary
file with mode 0600 on Unix and renames it into place. The replacement is not
atomic on Windows, but the file stays private there too.

## Installation

**Requirements:** Rust 1.88+, `git`, and a C toolchain for the TLS library.

```bash
cargo install --git https://github.com/batusaribay/otw.git --locked
```

## License

This project is licensed under the [MIT License](LICENSE).
