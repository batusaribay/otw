mod cache;
mod client;
mod config;
mod games;
mod html;
mod style;
mod walkthrough;

use std::collections::VecDeque;
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result, anyhow, bail};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use serde::Serialize;

use crate::cache::{Cache, human_age, human_bytes};
use crate::client::{Client, PAGE_TTL};
use crate::games::{Category, Game};
use crate::html::{Link, RenderOpts, Section};
use crate::style::{St, Style, visible_width};

static MODE: OnceLock<output::Mode> = OnceLock::new();
static SPEAK_TEXT: OnceLock<Mutex<String>> = OnceLock::new();

#[derive(Debug)]
struct UsageError(String);

impl std::fmt::Display for UsageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

pub(crate) fn usage(message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(UsageError(message.into()))
}

#[derive(Parser)]
#[command(name = "otw", version, about = "A Rust CLI for OverTheWire games")]
struct Cli {
    /// Use only locally cached pages; never touch the network
    #[arg(long, global = true)]
    offline: bool,

    /// Re-download pages instead of using the cache
    #[arg(long, global = true)]
    refresh: bool,

    /// Show link URLs after link text
    #[arg(long, global = true)]
    links: bool,

    /// Wrap output at COLS columns (0 disables wrapping)
    #[arg(short = 'w', long, global = true, value_name = "COLS")]
    width: Option<usize>,

    /// Do not wrap prose to the terminal width
    #[arg(long, global = true, conflicts_with = "width")]
    no_wrap: bool,

    /// Print to stdout instead of opening the pager
    #[arg(long, global = true)]
    no_pager: bool,

    /// Print output at 1200 characters per minute
    #[arg(long, global = true)]
    slow: bool,

    /// Read the text aloud with Piper
    #[arg(long, global = true, conflicts_with_all = ["slow", "links"])]
    speak: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// List every game and its server
    #[command(alias = "list")]
    Games {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show a game's overview and beginner notes
    #[command(alias = "show")]
    Info {
        /// Game name, e.g. bandit
        game: String,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show the task for the level you are logged in as
    #[command(alias = "l")]
    Level {
        /// Game name, e.g. bandit
        game: String,
        /// Level you are logged in as (default: 0)
        level: Option<String>,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Read a walkthrough from mayadevbe.me
    #[command(alias = "wt")]
    Walkthrough {
        /// Game name, e.g. bandit
        game: String,
        /// Level you are logged in as (default: 0)
        level: Option<String>,
        /// Print the walkthrough URL only
        #[arg(long, conflicts_with = "json")]
        url: bool,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Save, list, or remove level passwords
    #[command(alias = "password")]
    Pass {
        /// Game name, e.g. bandit
        game: String,
        /// Level you are logged in as (default: list saved levels)
        level: Option<String>,
        /// Password to save. Prefer --password-stdin; arguments are visible
        /// in shell history and process lists.
        password: Option<String>,
        /// Read the password from standard input instead of prompting
        #[arg(long, conflicts_with_all = ["password", "remove"], requires = "level")]
        password_stdin: bool,
        /// Remove the saved password
        #[arg(long, conflicts_with = "password", requires = "level")]
        remove: bool,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Search the notes of every level
    #[command(alias = "find")]
    Search {
        /// Text to look for
        query: String,
        /// Only search this game
        #[arg(short, long, value_name = "GAME")]
        game: Option<String>,
        /// Parallel downloads
        #[arg(short, long, default_value_t = 4, value_name = "N")]
        jobs: usize,
        /// Stop after N matches (0 = unlimited)
        #[arg(short = 'n', long, default_value_t = 40, value_name = "N")]
        limit: usize,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show the suggested order for playing the games
    Start {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show the game rules
    Rules {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Render any page from overthewire.org
    #[command(alias = "cat")]
    Page {
        /// Path such as /rules/ (or a full overthewire.org URL)
        path: String,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Inspect or manage the local page cache
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
    },
}

#[derive(Subcommand)]
enum CacheCommand {
    /// Show cache location, size and age
    Status {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Delete every cached page
    Clear,
    /// Download pages so they are available offline
    Fetch {
        /// Games to cache, e.g. bandit natas (default: all games with levels)
        games: Vec<String>,
        /// Cache every game with levels, plus the rules and walkthroughs
        #[arg(long, conflicts_with = "games")]
        all: bool,
        /// Parallel downloads
        #[arg(short, long, default_value_t = 4, value_name = "N")]
        jobs: usize,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

struct Cfg {
    style: Style,
    width: usize,
    links: bool,
    offline: bool,
    refresh: bool,
    credentials: config::Credentials,
}

impl Cfg {
    fn render_opts(&self) -> RenderOpts {
        RenderOpts {
            width: self.width,
            style: self.style,
            links: self.links,
        }
    }
}

fn main() {
    let matches = Cli::command()
        .color(clap::ColorChoice::Never)
        .styles(clap::builder::Styles::plain())
        .get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());

    let Some(command) = cli.command else {
        let mut command = Cli::command()
            .color(clap::ColorChoice::Never)
            .styles(clap::builder::Styles::plain());
        if let Err(error) = command.print_help()
            && error.kind() != io::ErrorKind::BrokenPipe
        {
            eprintln!("error: could not print help: {error}");
            std::process::exit(1);
        }
        return;
    };

    if let Err(error) = validate_command(&command) {
        eprintln!("error: {error:#}");
        std::process::exit(2);
    }
    if cli.offline && cli.refresh {
        eprintln!("error: --offline and --refresh cannot be combined");
        std::process::exit(2);
    }
    let json_command = command_is_json(&command);
    if json_command && cli.slow {
        eprintln!("error: --slow cannot be combined with --json");
        std::process::exit(2);
    }

    let config = match config::load() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("error: {error:#}");
            std::process::exit(1);
        }
    };
    let credentials = match config::load_credentials() {
        Ok(credentials) => credentials,
        Err(error) => {
            eprintln!("error: {error:#}");
            std::process::exit(1);
        }
    };
    // Speaking and paging compete for the terminal, so speech keeps stdout plain.
    let mode = output::Mode::resolve(cli.no_pager || cli.speak, cli.slow);
    if cli.speak {
        if json_command {
            eprintln!("error: --speak cannot be combined with --json");
            std::process::exit(2);
        }
        let supported = matches!(
            &command,
            Command::Info { .. }
                | Command::Level { .. }
                | Command::Walkthrough { url: false, .. }
                | Command::Page { .. }
                | Command::Rules { .. }
        );
        if !supported {
            eprintln!("error: --speak works with info, level, walkthrough, page, and rules");
            std::process::exit(2);
        }
        let _ = SPEAK_TEXT.set(Mutex::new(String::new()));
    }
    let width = resolve_width(cli.no_wrap, cli.width, &config);
    let cfg = Cfg {
        style: if mode.decorated() && !cli.speak {
            Style::auto()
        } else {
            Style::PLAIN
        },
        width,
        links: cli.links,
        offline: cli.offline,
        refresh: cli.refresh,
        credentials,
    };
    let _ = MODE.set(mode);
    if let Err(error) = run(command, &cfg) {
        eprintln!("error: {error:#}");
        let code = if error.downcast_ref::<UsageError>().is_some() {
            2
        } else {
            1
        };
        std::process::exit(code);
    }
    if SPEAK_TEXT.get().is_some() {
        let text = SPEAK_TEXT
            .get()
            .and_then(|buffer| buffer.lock().ok().map(|text| text.clone()))
            .unwrap_or_default();
        if let Err(error) = speak::say(&joined_text(&text)) {
            eprintln!("error: {error}");
            std::process::exit(1);
        }
    }
}

fn validate_command(command: &Command) -> Result<()> {
    match command {
        Command::Search { query, .. } if query.trim().is_empty() => {
            Err(usage("the search query is empty"))
        }
        Command::Page { path, .. } if path.trim().is_empty() => Err(usage("empty page path")),
        Command::Cache {
            command: CacheCommand::Fetch { games, all, .. },
        } if games.is_empty() && !all => Err(usage(
            "specify at least one game, or --all\n\nexample: otw cache fetch --all",
        )),
        _ => Ok(()),
    }
}

fn command_is_json(command: &Command) -> bool {
    match command {
        Command::Games { json }
        | Command::Info { json, .. }
        | Command::Level { json, .. }
        | Command::Walkthrough { json, .. }
        | Command::Pass { json, .. }
        | Command::Search { json, .. }
        | Command::Start { json }
        | Command::Rules { json }
        | Command::Page { json, .. } => *json,
        Command::Cache { command } => match command {
            CacheCommand::Status { json } => *json,
            CacheCommand::Fetch { json, .. } => *json,
            CacheCommand::Clear => false,
        },
    }
}

fn run(command: Command, cfg: &Cfg) -> Result<()> {
    match command {
        Command::Games { json } => {
            let client = Client::new(cfg.offline, cfg.refresh)?;
            let games = games::load(&client)?;
            cmd_games(&games, cfg, json)
        }
        Command::Info { game, json } => {
            let client = Client::new(cfg.offline, cfg.refresh)?;
            let games = games::load(&client)?;
            cmd_info(&client, &games, &game, cfg, json)
        }
        Command::Level { game, level, json } => {
            let client = Client::new(cfg.offline, cfg.refresh)?;
            let games = games::load(&client)?;
            cmd_level(&client, &games, &game, level.as_deref(), cfg, json)
        }
        Command::Walkthrough {
            game,
            level,
            url,
            json,
        } => {
            if url {
                return cmd_walkthrough_url(&game, level.as_deref());
            }
            let client = Client::new(cfg.offline, cfg.refresh)?;
            let games = games::load(&client)?;
            cmd_walkthrough(&games, &game, level.as_deref(), url, json, cfg)
        }
        Command::Pass {
            game,
            level,
            password,
            password_stdin,
            remove,
            json,
        } => cmd_pass(
            &game,
            level.as_deref(),
            password.as_deref(),
            password_stdin,
            remove,
            json,
        ),
        Command::Search {
            query,
            game,
            jobs,
            limit,
            json,
        } => {
            let client = Client::new(cfg.offline, cfg.refresh)?;
            let games = games::load(&client)?;
            cmd_search(
                &client,
                &games,
                &query,
                SearchArgs {
                    only_game: game.as_deref(),
                    jobs,
                    limit,
                    json,
                },
                cfg,
            )
        }
        Command::Start { json } => cmd_start(cfg, json),
        Command::Rules { json } => {
            let client = Client::new(cfg.offline, cfg.refresh)?;
            let raw = client.get("rules/", PAGE_TTL)?;
            let raw = expand_includes(&client, &raw, "rules/");
            let body = html::render_page(&raw, &cfg.render_opts());
            if json {
                let page = html::parse_page(&raw);
                print_json(&PageJson {
                    path: "rules/".to_string(),
                    url: format!("{}/rules/", client::BASE),
                    title: page.title,
                    sections: page.sections,
                    links: page.links,
                    text: page.text,
                })
            } else {
                if body.is_empty() {
                    bail!("the rules page has no readable content");
                }
                emit(&body);
                Ok(())
            }
        }
        Command::Page { path, json } => {
            let client = Client::new(cfg.offline, cfg.refresh)?;
            cmd_page(&client, &path, cfg, json)
        }
        Command::Cache { command } => cmd_cache(command, cfg),
    }
}

fn emit(text: &str) {
    let mode = MODE.get().copied().unwrap_or(output::Mode::Stdout);
    finish_output(output::write(text, mode));
    if let Some(buffer) = SPEAK_TEXT.get()
        && let Ok(mut spoken) = buffer.lock()
    {
        spoken.push_str(text);
    }
}

fn emit_direct(text: &str) {
    finish_output(output::write(text, output::Mode::Stdout));
}

fn finish_output(result: io::Result<()>) {
    if let Err(error) = result {
        if error.kind() == io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        eprintln!("error: could not write output: {error}");
        std::process::exit(1);
    }
}

/// Rendered pages wrap to the terminal width. Joining the lines inside a
/// paragraph keeps Piper from pausing at every visual break.
fn joined_text(text: &str) -> String {
    let mut out = String::new();
    let mut current = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !current.is_empty() {
                out.push_str(&current);
                out.push('\n');
                current.clear();
            }
            out.push('\n');
        } else if line.starts_with("  ") || line.starts_with('\t') {
            if !current.is_empty() {
                out.push_str(&current);
                out.push('\n');
                current.clear();
            }
            out.push_str(line);
            out.push('\n');
        } else {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(trimmed);
        }
    }
    if !current.is_empty() {
        out.push_str(&current);
        out.push('\n');
    }
    out
}

fn print_json<T: Serialize>(value: &T) -> Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    emit_direct(&format!("{text}\n"));
    Ok(())
}

fn footer_row(cfg: &Cfg, label: &str, value: &str) -> String {
    let padded = format!("{label:<9}");
    if cfg.width == 0 || 10 + visible_width(value) <= cfg.width {
        return format!("{} {value}\n", cfg.style.paint(St::Muted, &padded));
    }
    let mut out = String::new();
    out.push_str(&cfg.style.paint(St::Muted, label.trim()));
    out.push('\n');
    for line in wrap_text(value, cfg.width.saturating_sub(2)) {
        out.push_str("  ");
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// An explicit `--width` is a request for wrapping even when the config turns
/// wrapping off, so the command line wins over both config keys.
fn resolve_width(no_wrap: bool, cli_width: Option<usize>, config: &config::Config) -> usize {
    if no_wrap {
        return 0;
    }
    if let Some(width) = cli_width {
        return width;
    }
    if config.wrap == Some(false) {
        return 0;
    }
    match config.width {
        Some(width) => width,
        None => style::terminal_width().clamp(20, 100),
    }
}

/// Wrap plain text to a visible width, keeping words whole.
fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut line_width = 0usize;
    for word in text.split_whitespace() {
        let word_width = visible_width(word);
        if line.is_empty() {
            line.push_str(word);
            line_width = word_width;
        } else if line_width + 1 + word_width <= width {
            line.push(' ');
            line.push_str(word);
            line_width += 1 + word_width;
        } else {
            lines.push(std::mem::take(&mut line));
            line.push_str(word);
            line_width = word_width;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

fn section_heading(cfg: &Cfg, text: &str) -> String {
    format!("{}\n\n", cfg.style.paint(St::Bold, text))
}

#[derive(Serialize)]
struct GameJson {
    key: String,
    name: String,
    category: Category,
    description: &'static str,
    last_level: Option<u32>,
    last_page: Option<u32>,
    special_numbering: bool,
    host: Option<String>,
    port: Option<u16>,
    url: String,
    ssh: Option<String>,
}

impl GameJson {
    fn new(game: &Game) -> Self {
        Self {
            key: game.key.clone(),
            name: game.name.clone(),
            category: game.category,
            description: game.blurb,
            last_level: game.level_range().ok().map(|range| *range.end()),
            last_page: game.last,
            special_numbering: game.special,
            host: game.host.clone(),
            port: game.port,
            url: game.info_url(),
            ssh: game.ssh_command(0),
        }
    }
}

#[derive(Serialize)]
struct GameListJson {
    games: Vec<GameJson>,
}

fn cmd_games(games: &[Game], cfg: &Cfg, json: bool) -> Result<()> {
    if json {
        return print_json(&GameListJson {
            games: games.iter().map(GameJson::new).collect(),
        });
    }

    let name_width = games
        .iter()
        .map(|game| visible_width(&game.name))
        .max()
        .unwrap_or(10)
        .max(8)
        + 2;
    let blurb_width = games
        .iter()
        .map(|game| game.blurb.len())
        .max()
        .unwrap_or(16)
        + 2;

    let mut out = String::new();
    for category in [Category::Online, Category::Offline, Category::Released] {
        let group: Vec<&Game> = games
            .iter()
            .filter(|game| game.category == category)
            .collect();
        if group.is_empty() {
            continue;
        }
        out.push_str(&cfg.style.paint(St::Bold, category.title()));
        out.push('\n');
        for game in group {
            out.push_str(&format!(
                "  {:<name_width$} {:>7}   {:<blurb_width$} {}\n",
                game.name,
                game.levels_label(),
                game.blurb,
                cfg.style.paint(St::Muted, &game.where_label())
            ));
        }
        out.push('\n');
    }

    while out.ends_with("\n\n") {
        out.pop();
    }
    emit(&out);
    Ok(())
}

#[derive(Serialize)]
struct InfoJson {
    key: String,
    name: String,
    category: Category,
    description: &'static str,
    host: Option<String>,
    port: Option<u16>,
    last_level: Option<u32>,
    last_page: Option<u32>,
    special_numbering: bool,
    url: String,
    title: String,
    sections: Vec<Section>,
    links: Vec<Link>,
    text: String,
}

fn cmd_info(client: &Client, games: &[Game], name: &str, cfg: &Cfg, json: bool) -> Result<()> {
    let game = Game::find(games, name)?;
    let raw = client
        .get(&game.info_path(), PAGE_TTL)
        .with_context(|| format!("loading the {} overview", game.name))?;
    let raw = expand_includes(client, &raw, &game.info_path());

    if json {
        let page = html::parse_page(&raw);
        return print_json(&InfoJson {
            key: game.key.clone(),
            name: game.name.clone(),
            category: game.category,
            description: game.blurb,
            host: game.host.clone(),
            port: game.port,
            last_level: game.level_range().ok().map(|range| *range.end()),
            last_page: game.last,
            special_numbering: game.special,
            url: game.info_url(),
            title: page.title,
            sections: page.sections,
            links: page.links,
            text: page.text,
        });
    }

    let body = html::render_page(&raw, &cfg.render_opts());
    if body.is_empty() {
        bail!("the {} overview has no readable content", game.name);
    }

    let mut out = body;
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push('\n');

    if let (Some(host), Some(port)) = (&game.host, game.port) {
        out.push_str(&footer_row(cfg, "SSH", &format!("{host} port {port}")));
    } else if let Some(url) = game.web_url(0) {
        out.push_str(&footer_row(cfg, "Web", &game.where_label()));
        out.push_str(&footer_row(cfg, "Start", &url));
    } else {
        out.push_str(&footer_row(
            cfg,
            "Status",
            "released offline game · download only",
        ));
    }

    if game.last.is_some() {
        out.push_str(&footer_row(cfg, "Levels", &game.levels_label()));
    }

    emit(&out);
    Ok(())
}

#[derive(Serialize)]
struct LevelJson {
    game: String,
    name: String,
    level: u32,
    page: u32,
    title: String,
    url: String,
    read_as: Option<String>,
    ssh: Option<String>,
    web: Option<String>,
    host: Option<String>,
    port: Option<u16>,
    username: Option<String>,
    password: Option<String>,
    start: Option<StartJson>,
    sections: Vec<Section>,
    links: Vec<Link>,
    text: String,
}

#[derive(Serialize)]
struct StartJson {
    title: String,
    url: String,
    sections: Vec<Section>,
    links: Vec<Link>,
    text: String,
}

struct StartPage {
    title: String,
    url: String,
    body: String,
    page: html::Page,
}

fn cmd_level(
    client: &Client,
    games: &[Game],
    name: &str,
    level: Option<&str>,
    cfg: &Cfg,
    json: bool,
) -> Result<()> {
    let game = Game::find(games, name)?;
    let (level_number, page_number) = match level {
        Some(level) => {
            let level_number = games::parse_task_level(game, level)
                .map_err(|error| usage(format!("{error:#}")))?;
            let page = game
                .task_page(level_number)
                .map_err(|error| usage(format!("{error:#}")))?;
            (level_number, page)
        }
        None => (
            0,
            game.task_page(0)
                .map_err(|error| usage(format!("{error:#}")))?,
        ),
    };
    show_level(client, game, level_number, page_number, cfg, json)
}

fn show_level(
    client: &Client,
    game: &Game,
    level_number: u32,
    page_number: u32,
    cfg: &Cfg,
    json: bool,
) -> Result<()> {
    let raw = client
        .get(&game.level_path(page_number), PAGE_TTL)
        .with_context(|| format!("loading {} level {page_number}", game.name))?;
    let raw = expand_includes(client, &raw, &game.level_path(page_number));

    let title = game.level_title(page_number);
    let login_level = game.login_level(page_number);
    let host = game.host.clone();
    let port = game.port;
    let username = if host.is_some() || game.web_url(login_level).is_some() {
        Some(format!("{}{}", game.key, login_level))
    } else {
        None
    };
    let password = cfg
        .credentials
        .password(&game.key, login_level)
        .map(str::to_string);

    // Level 0 of a normal shell game starts with the login page (page 0) and
    // then the first task (page 1). Show both so one command starts the game.
    let include_start = level_number == 0 && page_number > 0;
    let start = if include_start {
        let start_path = game.level_path(0);
        let start_raw = client
            .get(&start_path, PAGE_TTL)
            .with_context(|| format!("loading {} starting page", game.name))?;
        let start_raw = expand_includes(client, &start_raw, &start_path);
        Some(StartPage {
            title: game.level_title(0),
            url: game.level_url(0),
            body: html::render_page(&start_raw, &cfg.render_opts()),
            page: html::parse_page(&start_raw),
        })
    } else {
        None
    };

    if json {
        let page = html::parse_page(&raw);
        return print_json(&LevelJson {
            game: game.key.clone(),
            name: game.name.clone(),
            level: level_number,
            page: page_number,
            title,
            url: game.level_url(page_number),
            read_as: game.read_as(page_number),
            ssh: game.ssh_command(login_level),
            web: game.web_url(page_number),
            host: host.clone(),
            port,
            username: username.clone(),
            password: password.clone(),
            start: start.as_ref().map(|start| StartJson {
                title: start.title.clone(),
                url: start.url.clone(),
                sections: start.page.sections.clone(),
                links: start.page.links.clone(),
                text: start.page.text.clone(),
            }),
            sections: page.sections,
            links: page.links,
            text: page.text,
        });
    }

    let body = html::render_page(&raw, &cfg.render_opts());
    if body.is_empty() {
        bail!("{} level {page_number} has no readable content", game.name);
    }

    let read_as = game
        .read_as(page_number)
        .map(|user| format!("Read as {user}"))
        .unwrap_or_else(|| "Starting point".to_string());

    let mut out = String::new();
    out.push_str(&cfg.style.paint(St::Heading, &game.name));
    out.push_str(&cfg.style.paint(St::Muted, " · "));
    if include_start {
        out.push_str(&cfg.style.paint(St::Bold, &game.level_title(0)));
    } else {
        out.push_str(&cfg.style.paint(St::Bold, &title));
    }
    out.push('\n');
    out.push_str(&cfg.style.paint(St::Muted, &read_as));
    out.push_str("\n\n");
    if let Some(start) = &start {
        out.push_str(&section_heading(cfg, "Start here"));
        out.push_str(&start.body);
        if !start.body.ends_with('\n') {
            out.push('\n');
        }
        out.push('\n');
        out.push_str(&section_heading(cfg, "First task"));
    }
    out.push_str(&body);

    let mut details = String::new();
    if let Some(host) = &host {
        details.push_str(&footer_row(cfg, "Host", host));
    }
    if let Some(port) = port {
        details.push_str(&footer_row(cfg, "Port", &port.to_string()));
    }
    if let Some(username) = &username {
        details.push_str(&footer_row(cfg, "Username", username));
    }
    if let Some(password) = &password {
        details.push_str(&footer_row(cfg, "Password", password));
    } else if username.is_some() {
        details.push_str(&footer_row(cfg, "Password", "not set in credentials.toml"));
    }
    if !details.is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push('\n');
        out.push_str(&details);
    }

    emit(&out);
    Ok(())
}

#[derive(Serialize)]
struct WalkthroughJson {
    game: String,
    name: String,
    level: u32,
    page: u32,
    title: String,
    url: String,
    text: String,
}

fn cmd_walkthrough_url(name: &str, level: Option<&str>) -> Result<()> {
    let key = name.trim().to_ascii_lowercase();
    let meta = games::META
        .iter()
        .find(|meta| meta.key == key)
        .ok_or_else(|| usage(format!("unknown game '{name}'")))?;
    let level_number = match level {
        Some(value) => games::parse_level_value(meta.key, value).ok_or_else(|| {
            usage(format!(
                "invalid level '{value}' for {} (expected a number, e.g. 3)",
                meta.name
            ))
        })?,
        None => 0,
    };
    let url = walkthrough::url_for_key(meta.key, level_number).ok_or_else(|| {
        anyhow!(
            "no walkthrough source for {} (available for {})",
            meta.name,
            walkthrough::GAMES
        )
    })?;
    emit(&format!("{url}\n"));
    Ok(())
}

fn cmd_walkthrough(
    games: &[Game],
    name: &str,
    level: Option<&str>,
    url_only: bool,
    json: bool,
    cfg: &Cfg,
) -> Result<()> {
    let game = Game::find(games, name)?;
    if !walkthrough::supported(game) {
        bail!(
            "no walkthrough source for {} (available for {})",
            game.name,
            walkthrough::GAMES
        );
    }
    let level_number = match level {
        Some(level) => {
            games::parse_task_level(game, level).map_err(|error| usage(format!("{error:#}")))?
        }
        None => 0,
    };
    let page = game
        .task_page(level_number)
        .map_err(|error| usage(format!("{error:#}")))?;
    let url = walkthrough::url(game, page).expect("supported game has a walkthrough URL");

    if url_only {
        emit(&format!("{url}\n"));
        return Ok(());
    }

    let raw = walkthrough::load(game, page, cfg.offline, cfg.refresh)?;
    let title = game.level_title(page);
    let text = html::render_article(
        &raw,
        &RenderOpts {
            width: cfg.width,
            style: Style::PLAIN,
            links: cfg.links,
        },
    );
    if text.is_empty() {
        bail!("the walkthrough at {url} has no readable content");
    }

    if json {
        return print_json(&WalkthroughJson {
            game: game.key.clone(),
            name: game.name.clone(),
            level: level_number,
            page,
            title,
            url,
            text,
        });
    }

    let body = if cfg.style.enabled() {
        html::render_article(&raw, &cfg.render_opts())
    } else {
        text
    };
    let credit = format!("walkthrough by MayADevBe · {url}");
    let mut out = String::new();
    out.push_str(&cfg.style.paint(St::Heading, &game.name));
    out.push_str(&cfg.style.paint(St::Muted, " · "));
    out.push_str(&cfg.style.paint(St::Bold, &title));
    out.push('\n');
    if cfg.width == 0 || visible_width(&credit) <= cfg.width {
        out.push_str(&cfg.style.paint(St::Muted, &credit));
        out.push('\n');
    } else {
        out.push_str(&cfg.style.paint(St::Muted, "walkthrough by MayADevBe"));
        out.push('\n');
        out.push_str(&cfg.style.paint(St::Muted, &url));
        out.push('\n');
    }
    out.push('\n');
    out.push_str(&body);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    emit(&out);
    Ok(())
}

fn cmd_pass(
    name: &str,
    level: Option<&str>,
    password: Option<&str>,
    password_stdin: bool,
    remove: bool,
    json: bool,
) -> Result<()> {
    let key = name.trim().to_ascii_lowercase();
    let game = games::META
        .iter()
        .find(|meta| meta.key == key)
        .ok_or_else(|| {
            usage(format!(
                "unknown game '{name}'\navailable games: {}",
                games::META
                    .iter()
                    .map(|meta| meta.key)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;
    let mut credentials = config::load_credentials()?;

    let Some(level) = level else {
        let levels = credentials.levels(game.key);
        if json {
            return print_json(&serde_json::json!({
                "game": game.key,
                "levels": levels,
            }));
        }
        if levels.is_empty() {
            emit(&format!("No saved passwords for {}.\n", game.name));
        } else {
            let list = levels
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            emit(&format!(
                "{} saved level(s) for {}: {list}\n",
                levels.len(),
                game.name
            ));
        }
        return Ok(());
    };

    let level = games::parse_level_value(game.key, level).ok_or_else(|| {
        usage(format!(
            "invalid level '{level}' for {} (expected a number, e.g. 3)",
            game.name
        ))
    })?;

    if remove {
        if !credentials.remove(game.key, level) {
            bail!("no saved password for {} level {level}", game.name);
        }
        config::save_credentials(&credentials)?;
        if json {
            return print_json(&serde_json::json!({
                "game": game.key,
                "level": level,
                "removed": true,
            }));
        }
        emit(&format!("Removed {} level {level}.\n", game.name));
        return Ok(());
    }

    let password = if password_stdin {
        read_password_line()?
    } else if let Some(value) = password {
        eprintln!(
            "warning: a password in an argument is visible in shell history and process lists; prefer --password-stdin or the prompt"
        );
        value.to_string()
    } else {
        read_password(game.key, level)?
    };
    if password.is_empty() {
        bail!("the password is empty");
    }
    if password.chars().any(char::is_control) {
        bail!("the password contains a control character");
    }

    credentials.set(game.key, level, &password);
    config::save_credentials(&credentials)?;
    if json {
        return print_json(&serde_json::json!({
            "game": game.key,
            "level": level,
            "saved": true,
        }));
    }
    emit(&format!("Saved {} level {level}.\n", game.name));
    Ok(())
}

fn read_password(key: &str, level: u32) -> Result<String> {
    if io::stdin().is_terminal() {
        eprint!("Password for {key}{level}: ");
        io::stderr().flush()?;
        let password = rpassword::read_password().context("could not read the password")?;
        eprintln!();
        Ok(password)
    } else {
        read_password_line()
    }
}

fn read_password_line() -> Result<String> {
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    Ok(input.trim_end_matches(['\r', '\n']).to_string())
}

fn cmd_start(cfg: &Cfg, json: bool) -> Result<()> {
    let steps: [(&str, &str); 4] = [
        ("bandit", "Unix/Linux basics, start here"),
        (
            "natas",
            "web security, or krypton (crypto) or leviathan (reverse engineering)",
        ),
        (
            "narnia",
            "binary exploitation, then behemoth → utumno → maze",
        ),
        (
            "vortex",
            "more binary exploitation when you want a bigger challenge",
        ),
    ];
    if json {
        let steps: Vec<_> = steps
            .iter()
            .map(|(game, note)| {
                serde_json::json!({
                    "game": game,
                    "description": note,
                })
            })
            .collect();
        return print_json(&serde_json::json!({ "steps": steps }));
    }

    let mut out = String::new();
    out.push_str(&cfg.style.paint(St::Bold, "Suggested order"));
    out.push('\n');
    out.push_str(&cfg.style.paint(
        St::Muted,
        "Start at the beginning and move on when you feel comfortable.",
    ));
    out.push_str("\n\n");

    for (index, (game, note)) in steps.iter().enumerate() {
        let number = format!("{}.", index + 1);
        let prefix = format!(
            "  {}  {:<10} ",
            cfg.style.paint(St::Muted, &number),
            cfg.style.paint(St::Heading, game),
        );
        let indent = 2 + visible_width(&number) + 2 + game.len().max(10) + 1;
        let lines = if cfg.width == 0 {
            vec![note.to_string()]
        } else {
            wrap_text(note, cfg.width.saturating_sub(indent))
        };
        for (position, line) in lines.iter().enumerate() {
            if position == 0 {
                out.push_str(&prefix);
            } else {
                out.push_str(&" ".repeat(indent));
            }
            out.push_str(line);
            out.push('\n');
        }
    }
    emit(&out);
    Ok(())
}

#[derive(Clone)]
struct Target {
    game: usize,
    page: u32,
    path: String,
}

struct Hit {
    game: usize,
    page: u32,
    before: String,
    matched: String,
    after: String,
}

fn find_hit(target: &Target, page: &html::Page, regex: &regex::Regex) -> Option<Hit> {
    for section in &page.sections {
        let flat = section
            .text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let Some(found) = regex.find(&flat) else {
            continue;
        };
        let (start, end) = (found.start(), found.end());
        let raw_before = &flat[..start];
        let truncated = raw_before.chars().count() > 70;
        let before: String = if truncated {
            raw_before
                .chars()
                .rev()
                .take(70)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect()
        } else {
            raw_before.to_string()
        };
        let before = if truncated {
            format!("…{}", before.trim_start())
        } else {
            before
        };
        let rest = &flat[end..];
        let after = if rest.chars().count() > 120 {
            format!("{}…", rest.chars().take(120).collect::<String>())
        } else {
            rest.to_string()
        };
        return Some(Hit {
            game: target.game,
            page: target.page,
            before,
            matched: flat[start..end].to_string(),
            after,
        });
    }
    None
}

#[derive(Serialize)]
struct SearchHitJson {
    game: String,
    name: String,
    level: Option<u32>,
    page: u32,
    title: String,
    url: String,
    snippet: String,
}

#[derive(Serialize)]
struct SearchJson {
    query: String,
    results: Vec<SearchHitJson>,
}

struct SearchArgs<'a> {
    only_game: Option<&'a str>,
    jobs: usize,
    limit: usize,
    json: bool,
}

fn cmd_search(
    client: &Client,
    games: &[Game],
    query: &str,
    args: SearchArgs<'_>,
    cfg: &Cfg,
) -> Result<()> {
    let SearchArgs {
        only_game,
        jobs,
        limit,
        json,
    } = args;
    let query = query.trim();
    if query.is_empty() {
        bail!("the search query is empty");
    }

    let mut selected: Vec<usize> = Vec::new();
    if let Some(name) = only_game {
        let game = Game::find(games, name)?;
        let _ = game.require_levels()?;
        let index = games
            .iter()
            .position(|candidate| candidate.key == game.key)
            .expect("game came from the list");
        selected.push(index);
    } else {
        for (index, game) in games.iter().enumerate() {
            if game.last.is_some() {
                selected.push(index);
            }
        }
    }

    let mut targets = Vec::new();
    for &index in &selected {
        let game = &games[index];
        let last = game.last.expect("selected games have levels");
        for page in 0..=last {
            targets.push(Target {
                game: index,
                page,
                path: game.level_path(page),
            });
        }
    }

    let total = targets.len();
    if total == 0 {
        bail!("no level pages to search");
    }

    let show_progress = style::stderr_is_tty();
    if show_progress {
        eprint!("searching {total} pages...");
    }

    let regex = regex::RegexBuilder::new(&regex::escape(query))
        .case_insensitive(true)
        .build()?;
    let hits = Mutex::new(Vec::<Hit>::new());
    let failures = Mutex::new(Vec::<(String, String)>::new());
    let done = AtomicUsize::new(0);
    let workers = jobs.clamp(1, 16);

    for chunk in targets.chunks(workers) {
        if limit > 0 && hits.lock().unwrap().len() >= limit {
            break;
        }
        std::thread::scope(|scope| {
            for target in chunk {
                let hits = &hits;
                let failures = &failures;
                let done = &done;
                let regex = &regex;
                scope.spawn(move || {
                    let result = (|| -> Result<Option<Hit>> {
                        let raw = client.get(&target.path, PAGE_TTL)?;
                        let raw = expand_includes(client, &raw, &target.path);
                        let page = html::parse_page(&raw);
                        Ok(find_hit(target, &page, regex))
                    })();

                    match result {
                        Ok(Some(hit)) => hits.lock().unwrap().push(hit),
                        Ok(None) => {}
                        Err(error) => failures
                            .lock()
                            .unwrap()
                            .push((target.path.clone(), format!("{error:#}"))),
                    }

                    let count = done.fetch_add(1, Ordering::Relaxed) + 1;
                    if show_progress {
                        eprint!("\rsearching {count}/{total} pages...");
                    }
                });
            }
        });
    }

    if show_progress {
        eprint!("\r\x1b[K");
    }

    let failures = failures.into_inner().unwrap();
    for (path, error) in failures.iter().take(3) {
        eprintln!("warning: /{path}: {error}");
    }
    if failures.len() > 3 {
        eprintln!("warning: {} more pages failed", failures.len() - 3);
    }

    let mut hits = hits.into_inner().unwrap();
    hits.sort_by_key(|hit| (hit.game, hit.page));
    let found_count = hits.len();
    if limit > 0 {
        hits.truncate(limit);
    }

    if json {
        let results = hits
            .iter()
            .map(|hit| SearchHitJson {
                game: games[hit.game].key.clone(),
                name: games[hit.game].name.clone(),
                level: games[hit.game].task_level(hit.page),
                page: hit.page,
                title: games[hit.game].level_title(hit.page),
                url: games[hit.game].level_url(hit.page),
                snippet: format!("{}{}{}", hit.before, hit.matched, hit.after),
            })
            .collect();
        print_json(&SearchJson {
            query: query.to_string(),
            results,
        })?;
        if found_count == 0 {
            bail!("no matches for '{query}'");
        }
        return Ok(());
    }

    if hits.is_empty() {
        bail!("no matches for '{query}'");
    }

    let mut out = String::new();
    let mut current_game = usize::MAX;
    for hit in &hits {
        if hit.game != current_game {
            if current_game != usize::MAX {
                out.push('\n');
            }
            out.push_str(&cfg.style.paint(St::Heading, &games[hit.game].name));
            out.push('\n');
            current_game = hit.game;
        }
        out.push_str(&format!(
            "  {}\n",
            cfg.style
                .paint(St::Bold, &games[hit.game].level_title(hit.page))
        ));

        let line = format!("{}{}{}", hit.before, hit.matched, hit.after);
        if cfg.width == 0 {
            out.push_str(&format!("    {line}\n"));
        } else {
            for piece in wrap_text(&line, cfg.width.saturating_sub(4)) {
                out.push_str(&format!("    {piece}\n"));
            }
        }
    }

    if found_count > hits.len() {
        out.push_str(&format!(
            "\n{}\n",
            cfg.style.paint(
                St::Muted,
                &format!("showing {} of {found_count} matches", hits.len())
            )
        ));
    }

    emit(&out);
    Ok(())
}

#[derive(Serialize)]
struct PageJson {
    path: String,
    url: String,
    title: String,
    sections: Vec<Section>,
    links: Vec<Link>,
    text: String,
}

/// Level pages have no `<h1>`; the site builds their title in JavaScript.
fn level_page_title(client: &Client, path: &str) -> Option<String> {
    let mut parts = path.split('/');
    if parts.next()? != "wargames" {
        return None;
    }
    let key = parts.next()?;
    let file = parts.next()?.strip_suffix(".html")?;
    if parts.next().is_some() {
        return None;
    }
    let page: u32 = file.strip_prefix(key)?.parse().ok()?;
    let games = games::load(client).ok()?;
    let game = games.iter().find(|game| game.key == key)?;
    Some(game.level_title(page))
}

fn include_regex() -> &'static regex::Regex {
    static REGEX: OnceLock<regex::Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        regex::Regex::new(r#"(?s)<script[^>]*>\s*renderCode\(\s*"([^"]+)"\s*\)\s*</script>"#)
            .expect("valid include regex")
    })
}

fn include_paths(html: &str, page_path: &str) -> Vec<String> {
    let directory = match page_path.rfind('/') {
        Some(index) => &page_path[..=index],
        None => "",
    };
    include_regex()
        .captures_iter(html)
        .map(|captures| format!("{directory}{}", &captures[1]))
        .collect()
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The site loads some level files (source code, instructions) with a
/// `renderCode("...")` JavaScript call. Fetch those files and inline them so
/// the terminal version is complete.
fn expand_includes(client: &Client, html: &str, page_path: &str) -> String {
    let directory = match page_path.rfind('/') {
        Some(index) => &page_path[..=index],
        None => "",
    };
    let mut out = String::with_capacity(html.len() + 4096);
    let mut last = 0;
    for captures in include_regex().captures_iter(html) {
        let whole = captures.get(0).expect("group 0");
        let name = &captures[1];
        out.push_str(&html[last..whole.start()]);
        let path = format!("{directory}{name}");
        match client.get(&path, PAGE_TTL) {
            Ok(code) => {
                out.push_str("<pre><code>");
                out.push_str(&escape_html(code.trim_end()));
                out.push_str("</code></pre>");
            }
            Err(error) => {
                out.push_str(&format!(
                    "<p><em>(could not load included file {}: {})</em></p>",
                    escape_html(name),
                    escape_html(&format!("{error:#}"))
                ));
            }
        }
        last = whole.end();
    }
    out.push_str(&html[last..]);
    out
}

fn page_path(path: &str) -> Result<String> {
    client::normalize_path(path).map_err(|error| usage(format!("{error:#}")))
}

fn cmd_page(client: &Client, path: &str, cfg: &Cfg, json: bool) -> Result<()> {
    let path = page_path(path)?;
    let raw = client
        .get(&path, PAGE_TTL)
        .with_context(|| format!("loading /{path}"))?;
    let raw = expand_includes(client, &raw, &path);

    if json {
        let page = html::parse_page(&raw);
        let title = if page.title.is_empty() {
            level_page_title(client, &path).unwrap_or_default()
        } else {
            page.title
        };
        return print_json(&PageJson {
            path: path.clone(),
            url: format!("{}/{}", client::BASE, path),
            title,
            sections: page.sections,
            links: page.links,
            text: page.text,
        });
    }

    let body = html::render_page(&raw, &cfg.render_opts());
    if body.is_empty() {
        bail!("/{path} has no readable main content");
    }
    emit(&body);
    Ok(())
}

#[derive(Serialize)]
struct CacheStatusJson {
    path: String,
    files: usize,
    bytes: u64,
    oldest_age_seconds: Option<u64>,
    newest_age_seconds: Option<u64>,
}

fn cmd_cache(command: CacheCommand, cfg: &Cfg) -> Result<()> {
    match command {
        CacheCommand::Status { json } => {
            let cache = Cache::new()?;
            let stats = cache.stats()?;
            let now = std::time::SystemTime::now();
            if json {
                return print_json(&CacheStatusJson {
                    path: cache.root().display().to_string(),
                    files: stats.files,
                    bytes: stats.bytes,
                    oldest_age_seconds: stats
                        .oldest
                        .and_then(|time| now.duration_since(time).ok())
                        .map(|age| age.as_secs()),
                    newest_age_seconds: stats
                        .newest
                        .and_then(|time| now.duration_since(time).ok())
                        .map(|age| age.as_secs()),
                });
            }
            let mut out = String::new();
            out.push_str(&footer_row(
                cfg,
                "Path",
                &cache.root().display().to_string(),
            ));
            out.push_str(&footer_row(cfg, "Files", &stats.files.to_string()));
            out.push_str(&footer_row(cfg, "Size", &human_bytes(stats.bytes)));
            out.push_str(&footer_row(
                cfg,
                "Oldest",
                &stats
                    .oldest
                    .map(human_age)
                    .unwrap_or_else(|| "-".to_string()),
            ));
            out.push_str(&footer_row(
                cfg,
                "Newest",
                &stats
                    .newest
                    .map(human_age)
                    .unwrap_or_else(|| "-".to_string()),
            ));
            emit(&out);
            Ok(())
        }
        CacheCommand::Clear => {
            let cache = Cache::new()?;
            let stats = cache.clear()?;
            emit(&format!(
                "removed {} files ({}) from {}\n",
                stats.files,
                human_bytes(stats.bytes),
                cache.root().display()
            ));
            Ok(())
        }
        CacheCommand::Fetch {
            games,
            all,
            jobs,
            json,
        } => {
            let client = Client::new(cfg.offline, cfg.refresh)?;
            let all_games = games::load(&client)?;

            let wanted: Vec<&Game> = if all {
                all_games.iter().collect()
            } else {
                let mut wanted = Vec::new();
                for name in &games {
                    wanted.push(Game::find(&all_games, name)?);
                }
                wanted
            };

            let mut targets: Vec<String> = Vec::new();
            if all {
                targets.push("rules/".to_string());
            }
            for game in &wanted {
                targets.push(game.info_path());
                if let Some(last) = game.last {
                    for page in 0..=last {
                        targets.push(game.level_path(page));
                    }
                }
            }
            let total = targets.len();
            if total == 0 {
                bail!("nothing to fetch");
            }

            let show_progress = style::stderr_is_tty();
            if show_progress {
                eprint!("fetching {total} pages...");
            }
            let queue = Mutex::new(VecDeque::from(targets));
            let failures = Mutex::new(Vec::<(String, String)>::new());
            let ok = AtomicUsize::new(0);
            let done = AtomicUsize::new(0);
            let workers = jobs.clamp(1, 16);

            std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| {
                        loop {
                            let target = {
                                let mut queue = queue.lock().unwrap();
                                queue.pop_front()
                            };
                            let Some(target) = target else {
                                break;
                            };
                            match client.get_cached(&target, PAGE_TTL) {
                                Ok(html) => {
                                    for include in include_paths(&html, &target) {
                                        if let Err(error) = client.get_cached(&include, PAGE_TTL) {
                                            failures
                                                .lock()
                                                .unwrap()
                                                .push((include.clone(), format!("{error:#}")));
                                        }
                                    }
                                    ok.fetch_add(1, Ordering::Relaxed);
                                }
                                Err(error) => failures
                                    .lock()
                                    .unwrap()
                                    .push((target.clone(), format!("{error:#}"))),
                            }
                            let count = done.fetch_add(1, Ordering::Relaxed) + 1;
                            if show_progress {
                                eprint!("\rfetching {count}/{total} pages...");
                            }
                        }
                    });
                }
            });

            if show_progress {
                eprint!("\r\x1b[K");
            }

            let failures = failures.into_inner().unwrap();
            let page_failures = failures.len();
            for (path, error) in failures.iter().take(3) {
                eprintln!("warning: /{path}: {error}");
            }
            if failures.len() > 3 {
                eprintln!("warning: {} more pages failed", failures.len() - 3);
            }
            let ok = ok.into_inner();

            let mut walkthrough_targets: Vec<(&Game, u32)> = Vec::new();
            let discovery_failures = Mutex::new(Vec::<(String, String)>::new());
            for game in &wanted {
                if !walkthrough::supported(game) {
                    continue;
                }
                match walkthrough::available(game, cfg.offline, cfg.refresh) {
                    Ok(pages) => {
                        walkthrough_targets.extend(pages.into_iter().map(|page| (*game, page)));
                    }
                    Err(error) => discovery_failures
                        .lock()
                        .unwrap()
                        .push((game.key.clone(), format!("{error:#}"))),
                }
            }
            let discovery_failures = discovery_failures.into_inner().unwrap();
            for (game, error) in discovery_failures.iter().take(3) {
                eprintln!("warning: {game}: {error}");
            }

            let walkthrough_total = walkthrough_targets.len();
            let ok_walkthroughs = AtomicUsize::new(0);
            let mut walkthrough_failures = 0usize;
            if walkthrough_total > 0 {
                if show_progress {
                    eprint!("fetching {walkthrough_total} walkthroughs...");
                }
                let queue = Mutex::new(VecDeque::from(walkthrough_targets));
                let failures = Mutex::new(Vec::<(String, String)>::new());
                let done = AtomicUsize::new(0);
                std::thread::scope(|scope| {
                    for _ in 0..workers {
                        scope.spawn(|| {
                            loop {
                                let target = {
                                    let mut queue = queue.lock().unwrap();
                                    queue.pop_front()
                                };
                                let Some((game, page)) = target else {
                                    break;
                                };
                                match walkthrough::load_cached(game, page, cfg.offline, cfg.refresh)
                                {
                                    Ok(_) => {
                                        ok_walkthroughs.fetch_add(1, Ordering::Relaxed);
                                    }
                                    Err(error) => failures.lock().unwrap().push((
                                        format!("{} level {page}", game.key),
                                        format!("{error:#}"),
                                    )),
                                }
                                let count = done.fetch_add(1, Ordering::Relaxed) + 1;
                                if show_progress {
                                    eprint!(
                                        "\rfetching {count}/{walkthrough_total} walkthroughs..."
                                    );
                                }
                            }
                        });
                    }
                });
                if show_progress {
                    eprint!("\r\x1b[K");
                }
                let failures = failures.into_inner().unwrap();
                walkthrough_failures = failures.len();
                for (path, error) in failures.iter().take(3) {
                    eprintln!("warning: {path}: {error}");
                }
                if failures.len() > 3 {
                    eprintln!("warning: {} more walkthroughs failed", failures.len() - 3);
                }
            }
            let ok_walkthroughs = ok_walkthroughs.into_inner();

            if ok == 0 && ok_walkthroughs == 0 {
                bail!("could not cache any pages");
            }
            if json {
                return print_json(&serde_json::json!({
                    "pages": {"cached": ok, "total": total},
                    "walkthroughs": {"cached": ok_walkthroughs, "total": walkthrough_total},
                    "failures": page_failures + walkthrough_failures,
                    "cache": client.cache().root().display().to_string(),
                }));
            }

            let mut summary = format!("cached {ok}/{total} pages");
            if walkthrough_total > 0 {
                summary.push_str(&format!(
                    " and {ok_walkthroughs}/{walkthrough_total} walkthroughs"
                ));
            }
            summary.push_str(&format!(" in {}\n", client.cache().root().display()));
            emit(&summary);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_snippets_keep_unicode_boundaries_and_context() {
        let target = Target {
            game: 2,
            page: 3,
            path: "wargames/bandit/bandit3.html".to_string(),
        };
        let page = html::Page {
            sections: vec![
                Section {
                    heading: None,
                    text: "Nothing here.".to_string(),
                },
                Section {
                    heading: Some("Goal".to_string()),
                    text: format!("{} Password {}", "é".repeat(80), "界".repeat(130)),
                },
            ],
            ..html::Page::default()
        };
        let regex = regex::RegexBuilder::new("password")
            .case_insensitive(true)
            .build()
            .unwrap();
        let hit = find_hit(&target, &page, &regex).unwrap();
        assert_eq!(hit.game, 2);
        assert_eq!(hit.page, 3);
        assert_eq!(hit.matched, "Password");
        assert!(hit.before.starts_with('…'));
        assert!(hit.before.chars().count() <= 71);
        assert!(hit.after.ends_with('…'));
        assert!(hit.after.chars().count() <= 121);
    }

    #[test]
    fn parses_password_commands() {
        let cli = Cli::try_parse_from(["otw", "pass", "bandit", "3", "secret"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Pass {
                game,
                level: Some(level),
                password: Some(password),
                remove: false,
                ..
            }) if game == "bandit" && level == "3" && password == "secret"
        ));
        let cli = Cli::try_parse_from(["otw", "pass", "bandit"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Pass { level: None, .. })
        ));
        assert!(Cli::try_parse_from(["otw", "pass", "bandit", "3", "secret", "--remove"]).is_err());
        assert!(Cli::try_parse_from(["otw", "pass", "bandit", "--remove"]).is_err());
        assert!(Cli::try_parse_from(["otw", "pass", "bandit", "3", "--password-stdin"]).is_ok());
        assert!(
            Cli::try_parse_from(["otw", "pass", "bandit", "3", "secret", "--password-stdin"])
                .is_err()
        );
    }

    #[test]
    fn speak_conflicts_with_other_output_modes_and_links() {
        assert!(Cli::try_parse_from(["otw", "--speak", "info", "bandit"]).is_ok());
        assert!(Cli::try_parse_from(["otw", "--speak", "--no-pager", "info", "bandit"]).is_ok());
        assert!(Cli::try_parse_from(["otw", "--speak", "--slow", "info", "bandit"]).is_err());
        assert!(Cli::try_parse_from(["otw", "--speak", "--links", "info", "bandit"]).is_err());
    }

    #[test]
    fn cache_fetch_all_conflicts_with_named_games() {
        assert!(Cli::try_parse_from(["otw", "cache", "fetch", "--all"]).is_ok());
        assert!(Cli::try_parse_from(["otw", "cache", "fetch", "bandit"]).is_ok());
        assert!(Cli::try_parse_from(["otw", "cache", "fetch", "--all", "bandit"]).is_err());
    }

    #[test]
    fn invalid_page_paths_are_usage_errors() {
        assert_eq!(page_path("/rules/").unwrap(), "rules/");
        let error = page_path("../rules/").unwrap_err();
        assert!(error.downcast_ref::<UsageError>().is_some());
        let error = page_path("https://example.org/rules/").unwrap_err();
        assert!(error.downcast_ref::<UsageError>().is_some());
    }

    #[test]
    fn empty_queries_and_missing_fetch_arguments_are_usage_errors() {
        for command in [
            Command::Search {
                query: "  ".to_string(),
                game: None,
                jobs: 4,
                limit: 40,
                json: false,
            },
            Command::Cache {
                command: CacheCommand::Fetch {
                    games: Vec::new(),
                    all: false,
                    jobs: 4,
                    json: false,
                },
            },
            Command::Page {
                path: " ".to_string(),
                json: false,
            },
        ] {
            let error = validate_command(&command).unwrap_err();
            assert!(error.downcast_ref::<UsageError>().is_some());
        }
    }

    #[test]
    fn builds_walkthrough_urls_without_the_manifest() {
        assert_eq!(
            walkthrough::url_for_key("bandit", 3).as_deref(),
            Some("https://mayadevbe.me/posts/overthewire/bandit/level4/")
        );
        assert_eq!(
            walkthrough::url_for_key("natas", 3).as_deref(),
            Some("https://mayadevbe.me/posts/overthewire/natas/natas3/")
        );
        assert_eq!(
            walkthrough::url_for_key("krypton", 3).as_deref(),
            Some("https://mayadevbe.me/posts/overthewire/krypton/level3/")
        );
        assert!(walkthrough::url_for_key("narnia", 3).is_none());
    }

    #[test]
    fn wraps_plain_text_to_the_requested_width() {
        assert_eq!(
            wrap_text("one two three four", 9),
            vec!["one two", "three", "four"]
        );
        assert!(wrap_text("", 80).is_empty());
    }

    #[test]
    fn explicit_width_beats_disabled_wrapping_in_config() {
        let config = config::Config {
            width: Some(100),
            wrap: Some(false),
        };
        assert_eq!(resolve_width(false, Some(60), &config), 60);
        assert_eq!(resolve_width(false, None, &config), 0);
        assert_eq!(resolve_width(false, Some(0), &config), 0);
        assert_eq!(resolve_width(true, Some(60), &config), 0);

        let config = config::Config {
            width: Some(100),
            wrap: None,
        };
        assert_eq!(resolve_width(false, None, &config), 100);
        assert_eq!(resolve_width(false, Some(50), &config), 50);
    }

    #[test]
    fn footer_rows_wrap_instead_of_overflowing() {
        let cfg = Cfg {
            style: Style::PLAIN,
            width: 20,
            links: false,
            offline: false,
            refresh: false,
            credentials: config::Credentials::default(),
        };
        let row = footer_row(&cfg, "Host", "bandit.labs.overthewire.org");
        assert_eq!(row, "Host\n  bandit.labs.overthewire.org\n");
        let row = footer_row(&cfg, "Port", "2220");
        assert_eq!(row, "Port      2220\n");
    }

    #[test]
    fn no_pager_and_slow_are_compatible() {
        assert!(Cli::try_parse_from(["otw", "--no-pager", "--slow", "games"]).is_ok());
        assert!(Cli::try_parse_from(["otw", "--slow", "games"]).is_ok());
        assert!(Cli::try_parse_from(["otw", "games"]).is_ok());
    }
}
