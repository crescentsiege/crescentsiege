//! Thin command-line entry point for `cs-server` (SRV-001, SRV-002, SRV-031, ARCH-061).
//!
//! Write commands open the database offline. While a running server holds the database's
//! run lock, they go to that server's status socket instead (found through `--config` or
//! `--socket`), and the server runs them live.

use std::ffi::OsString;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use cs_pack_core::{Channel, Limits as ContentLimits, RealmId};
use cs_platform::log::LogSettings;
use cs_server::admin::moderation::Request as ModerationRequest;
use cs_server::admin::{self, AdminCommand, AdminContext, character::ListCharactersOptions};
use cs_server::config::{self, ContentConfig, ServerConfig, default_status_socket};
use cs_server::ops::client;
use cs_server::ops::protocol::{Password, Request};
use cs_server::ops::shutdown;
use cs_server::report::chain;
use cs_server::server::{Server, ServerError, StopFile};
use cs_storage::{DEFAULT_BUSY_TIMEOUT, WorldId, ZoneId};

const PROGRAM_NAME: &str = "cs-server";
/// Status socket time-outs when no configuration names them.
const DEFAULT_SOCKET_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Parser)]
#[command(name = "cs-server", about = "The Crescent Siege server.")]
struct Cli {
    /// Path to the TOML server configuration file.
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    /// SQLite database file (for storage commands without --config, or to override storage.path).
    #[arg(long, global = true)]
    db: Option<PathBuf>,

    /// Configuration override in `section.key=value` form (repeatable).
    #[arg(long = "set", value_name = "SECTION.KEY=VALUE", global = true)]
    overrides: Vec<OsString>,

    /// Path of a running server's status socket (overrides `[server] status_socket`; SRV-031).
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start the server with the given configuration (SRV-001).
    Run {
        /// Write this file once the server is ready and its shutdown signal handlers are installed,
        /// and remove it on exit, last, after the saves and the database's close. Supervisors and
        /// tests wait for it instead of sleeping.
        #[arg(long, value_name = "PATH")]
        ready_file: Option<PathBuf>,
        /// Shut down, as on SIGTERM or Ctrl-C, when this file appears (checked every 250 ms; its
        /// contents are ignored, and it is removed when seen, so creating it again skips the
        /// countdown). A file already there at start-up is removed first; the server refuses to
        /// start if it cannot be removed.
        #[arg(long, value_name = "PATH")]
        stop_file: Option<PathBuf>,
    },
    /// Inspect effective configuration or schema (ARCH-061).
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Manage accounts in server storage (SRV-002).
    Account {
        #[command(subcommand)]
        action: AccountAction,
    },
    /// Manage characters in server storage (SRV-002).
    Character {
        #[command(subcommand)]
        action: CharacterAction,
    },
    /// Inspect or change an account's mall balance (MCS-063).
    Mall {
        #[command(subcommand)]
        action: cs_server::mall::admin::Command,
    },
    /// Manage clans in server storage (CSS-161).
    Clan {
        #[arg(long, global = true)]
        world: Option<u16>,
        #[command(subcommand)]
        action: admin::social::ClanCommand,
    },
    /// List or close players' reports, live or on a stopped realm (GM-012, WAR-086).
    Report {
        /// World ID. The server's default world is used if omitted.
        #[arg(long, global = true)]
        world: Option<WorldId>,
        #[command(subcommand)]
        action: ReportAction,
    },
    /// List running mutes, detentions and bans, and the ban history (GM-012).
    Moderation {
        /// World ID. The server's default world is used if omitted.
        #[arg(long, global = true)]
        world: Option<WorldId>,
        #[command(subcommand)]
        action: ModerationAction,
    },
    /// Manage mail in server storage (CSS-161).
    Mail {
        #[arg(long, global = true)]
        world: Option<u16>,
        #[command(subcommand)]
        action: MailAction,
    },
    /// Apply pending numbered SQLite schema migrations (SRV-002, ARCH-093).
    Migrate,
    /// Back up SQLite to a new file, including while the realm is running (OPS-031). The copy
    /// is checked with PRAGMA integrity_check before it is published; one that fails is deleted
    /// and the command exits with status 4.
    Backup {
        /// Destination file, which must not already exist.
        file: PathBuf,
    },
    /// Run PRAGMA integrity_check on any database file, read-only (OPS-031). Prints `ok`, or the
    /// first problems and exits with status 4; exits with status 1 when the file can't be read.
    CheckDatabase {
        /// The database file to check, which is never changed.
        file: PathBuf,
    },
    /// Load and validate every server-side asset of a content release (SRV-002, SRV-004).
    CheckContent(CheckContentArgs),
    /// Reload a running server's profile through its status socket (SRV-032).
    Reload,
    /// Reload a running server's entry notices (WAR-112).
    ReloadNotices,
    /// Broadcast a notice to players on the running server (WAR-111).
    Notice { text: String },
    /// Manage wars on the running server (WAR-115).
    War {
        /// World ID. The server's default world is used if omitted.
        #[arg(long, global = true)]
        world: Option<WorldId>,
        #[command(subcommand)]
        action: WarAction,
    },
    /// Change a hosted world on the running server through its status socket (SRV-031).
    World {
        #[command(subcommand)]
        action: WorldAction,
    },
    /// Shut a running server down gracefully through its status socket, as SIGTERM does
    /// (SRV-002, SRV-003). Run again during the countdown to skip the rest of it.
    Shutdown {
        /// Countdown announced to players before the saves: seconds (`30`, `30s`) or minutes
        /// (`2m`), at most 1h. Defaults to the configured `[server] shutdown_countdown`.
        #[arg(long, value_name = "DURATION", value_parser = shutdown::parse_countdown)]
        countdown: Option<Duration>,
    },
    /// Print a running server's status numbers through its status socket (SRV-030, SRV-031).
    Status {
        /// Print the report as JSON instead of the status line.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum MailAction {
    Purge,
}

#[derive(Debug, Subcommand)]
enum ReportAction {
    /// List the open reports, newest first.
    List,
    /// Close an open report, with an optional reason.
    Close { id: u32, reason: Option<String> },
}

#[derive(Debug, Subcommand)]
enum ModerationAction {
    /// List running mutes, detentions and bans.
    List {
        /// Also print every ban and unban with its time, author and reason.
        #[arg(long)]
        history: bool,
    },
}

#[derive(Debug, Subcommand)]
enum WarAction {
    /// Open a war, optionally overriding its configured duration.
    Open { war: u16, minutes: Option<u32> },
    /// Start a war's closing steps.
    Close { war: u16 },
    /// List war definitions and their current state.
    List,
}

#[derive(Debug, Subcommand)]
enum WorldAction {
    /// Set a world's status until the next restart, which reads `world.status` again. `locked`
    /// and `maintenance` close the world to accounts with GM level 0 at server selection and
    /// at world entry; GM accounts still enter. Characters already in the world stay.
    Status {
        /// World ID.
        id: WorldId,
        /// The new status.
        #[arg(value_enum)]
        status: config::WorldStatus,
    },
}

#[derive(Debug, Subcommand)]
enum ConfigAction {
    /// Print effective configuration values and their winning sources.
    Dump,
    /// Print all declared configuration keys, defaults, ranges and descriptions.
    Schema,
}

#[derive(Debug, Subcommand)]
enum AccountAction {
    /// Create a new account (reads password from --password-file or stdin, never argv).
    Create {
        name: String,
        #[arg(long)]
        password_file: Option<PathBuf>,
        /// Make up a random password and print it once, instead of reading one.
        #[arg(long, conflicts_with = "password_file")]
        generate_password: bool,
    },
    /// List all accounts.
    List,
    /// Change an account's password (reads password from --password-file or stdin, never argv).
    SetPassword {
        name: String,
        #[arg(long)]
        password_file: Option<PathBuf>,
    },
    /// Ban an account with an optional end time and reason (ACC-006).
    Ban {
        name: String,
        /// Optional end time: RFC 3339 UTC timestamp, Unix seconds, or duration (e.g. 24h, 7d).
        #[arg(long)]
        until: Option<String>,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Remove any active ban on an account (ACC-006).
    Unban { name: String },
    /// Set an account's GM level (0 = player, 1 = helper, 2 = GM, 3 = admin; ACC-007).
    SetGm { name: String, level: u8 },
}

#[derive(Debug, Subcommand)]
enum CharacterAction {
    /// List characters (defaults to the first configured world).
    List {
        #[arg(long)]
        world: Option<WorldId>,
        #[arg(long, conflicts_with = "world")]
        all_worlds: bool,
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        include_deleted: bool,
    },
    /// Rename an active character, holding the old name (CHA-008).
    Rename {
        /// Character name (in --world) or numeric ID with --by-id.
        character: String,
        new_name: String,
        #[arg(long)]
        world: Option<WorldId>,
        #[arg(long, conflicts_with = "world")]
        by_id: bool,
    },
    /// Move an active character to a new zone and position (SRV-002).
    Move {
        /// Character name (in --world) or numeric ID with --by-id.
        character: String,
        #[arg(long)]
        zone: ZoneId,
        #[arg(long, allow_hyphen_values = true)]
        x: f32,
        #[arg(long, allow_hyphen_values = true)]
        y: f32,
        #[arg(long, allow_hyphen_values = true)]
        z: f32,
        #[arg(long, allow_hyphen_values = true)]
        heading: Option<f32>,
        #[arg(long)]
        world: Option<WorldId>,
        #[arg(long, conflicts_with = "world")]
        by_id: bool,
    },
    /// Mute a character, online or offline, for some minutes (0 ends its mute; GM-012).
    Mute {
        /// Character name (in --world).
        character: String,
        minutes: u32,
        reason: Option<String>,
        #[arg(long)]
        world: Option<WorldId>,
    },
    /// End a character's detention (GM-012, WAR-087).
    Release {
        /// Character name (in --world).
        character: String,
        #[arg(long)]
        world: Option<WorldId>,
    },
    /// Print a character's item and money rows of the item log, for disputes (GM-012, ISV-110).
    History {
        /// Character name (in --world).
        character: String,
        /// From this time: RFC 3339, Unix seconds, or a duration ago (e.g. 2h, 7d).
        #[arg(long)]
        since: Option<String>,
        /// Up to this time, in the same forms.
        #[arg(long)]
        until: Option<String>,
        /// Only rows of these kinds (e.g. trade_in trade_out); repeatable.
        #[arg(long = "kind", num_args = 1.., value_name = "KIND")]
        kinds: Vec<String>,
        /// Print one JSON object instead of lines.
        #[arg(long)]
        json: bool,
        #[arg(long)]
        world: Option<WorldId>,
    },
    /// Restore a soft-deleted character within purge_days (CHA-004).
    Restore {
        /// Character name (in --world) or numeric ID with --by-id.
        character: String,
        #[arg(long)]
        slot: Option<u8>,
        #[arg(long)]
        world: Option<WorldId>,
        #[arg(long, conflicts_with = "world")]
        by_id: bool,
    },
}

#[derive(Debug, Args)]
struct CheckContentArgs {
    /// Override the configured path. Signed output mode expects a directory; cache mode also accepts a `.release` file.
    #[arg(long)]
    path: Option<PathBuf>,
    /// Expected realm ID in cache mode (overrides `[content].realm`).
    #[arg(long)]
    realm: Option<String>,
    /// Release channel name in cache mode (overrides `[content].channel`).
    #[arg(long)]
    channel: Option<String>,
    /// Optional `.csrealm` file for signature verification (overrides `[content].realm_file`).
    #[arg(long)]
    realm_file: Option<PathBuf>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Command::Run {
        ready_file,
        stop_file,
    } = &cli.command
    {
        return run(&cli, ready_file.as_deref(), stop_file.as_deref());
    }
    match execute(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("{PROGRAM_NAME}: {}", failure.message);
            ExitCode::from(failure.code)
        }
    }
}

/// A command that failed: the message `main` prints and the exit status. Every failure exits
/// 1, except an offline admin command given a database that needs `migrate` first, which exits
/// 2 (ARCH-093, Q-1690), and a damaged database, which exits 4 (OPS-030): `migrate` refusing
/// one, `backup` whose copy fails its check, and `check-database` finding problems (OPS-031).
#[derive(Debug)]
struct Failure {
    message: String,
    code: u8,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self { message, code: 1 }
    }
}

impl From<admin::AdminError> for Failure {
    fn from(error: admin::AdminError) -> Self {
        Self {
            message: chain(&error),
            code: error.exit_code(),
        }
    }
}

/// `cs-server run`. Exit status (SRV-003): 0 after a clean shutdown (every save confirmed,
/// storage drained); 2 when the shutdown saves timed out (`[server] shutdown_save_timeout`;
/// the log names the characters not confirmed saved); 3 when a third signal forced an
/// immediate exit; 4 when the database failed its start-up check (OPS-031); 1 for any other
/// failure.
fn run(cli: &Cli, ready_file: Option<&Path>, stop_file: Option<&Path>) -> ExitCode {
    let fail = |message: &str| {
        eprintln!("{PROGRAM_NAME}: {message}");
        ExitCode::FAILURE
    };
    let Some(config_path) = cli.config.as_deref() else {
        return fail("run requires --config <file> (SRV-001)");
    };
    let overrides: Vec<&std::ffi::OsStr> = cli.overrides.iter().map(OsString::as_os_str).collect();
    let mut cfg = match ServerConfig::load(Some(config_path), &overrides) {
        Ok(cfg) => cfg,
        Err(err) => return fail(&chain(&err)),
    };
    if let Some(db) = cli.db.clone() {
        cfg.set_storage_path(db);
    }
    let log = match cs_server::logging::init(&cfg.log.to_platform(), &cfg.log.audit()) {
        Ok(guard) => guard,
        Err(err) => return fail(&chain(&err)),
    };
    let code = serve(cfg, ready_file, stop_file);
    // SRV-010, ARCH-120: every line goes through the log queues, so before the process exits
    // (0, 2, 3 or 1) the writer thread writes what is still queued, waiting at most
    // `SHUTDOWN_FLUSH_TIMEOUT`. The runtime is gone by now, so no task adds lines. A panic on
    // this thread unwinds through `log`, whose drop does the same.
    if let Err(err) = log.flush() {
        eprintln!("{PROGRAM_NAME}: the log may miss its last lines: {}", chain(&err));
    }
    code
}

/// `cs-server run` after logging has started: the server, until it stops.
fn serve(cfg: ServerConfig, ready_file: Option<&Path>, stop_file: Option<&Path>) -> ExitCode {
    let fail = |message: &str| {
        eprintln!("{PROGRAM_NAME}: {message}");
        ExitCode::FAILURE
    };
    // Before anything is opened: a stale stop file must not stop the new server at once.
    let stop_file = match stop_file.map(StopFile::prepare).transpose() {
        Ok(stop_file) => stop_file,
        Err(err) => return fail(&chain(&err)),
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => return fail(&format!("failed to build tokio runtime: {}", chain(&err))),
    };
    let result = runtime.block_on(async {
        let server = Server::start(cfg).await?;
        server.run_until_signal(ready_file, stop_file).await
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let code = err.exit_code();
            eprintln!("{PROGRAM_NAME}: {}", chain(&err));
            if matches!(err, ServerError::Forced) {
                // Do not wait for tasks or blocking threads still saving.
                runtime.shutdown_background();
            }
            ExitCode::from(code)
        }
    }
}

fn execute(cli: Cli) -> Result<(), Failure> {
    match cli.command {
        Command::Config { action } => {
            let mut stdout = io::stdout().lock();
            Ok(match action {
                ConfigAction::Schema => {
                    config::handle_config_command("schema", None, &[], &mut stdout).map_err(|err| chain(&err))
                }
                ConfigAction::Dump => {
                    config::handle_config_command("dump", cli.config.as_deref(), &cli.overrides, &mut stdout)
                        .map_err(|err| chain(&err))
                }
            }?)
        }
        // Handled by `run` in `main`, for its exit status.
        Command::Run { .. } => Err("internal error: run is handled separately".to_owned().into()),
        Command::Migrate => {
            let cfg = load_optional_config(cli.config.as_deref(), &cli.overrides)?;
            let _log_guard = init_admin_logging(cfg.as_ref())?;
            let db_path = resolve_db_path(cli.db.as_deref(), cfg.as_ref())?;
            let mut stdout = io::stdout().lock();
            // Keeps the error's exit status: 4 for a damaged database (OPS-031).
            admin::migrate(&db_path, cfg.as_ref(), &mut stdout).map_err(Failure::from)?;
            Ok(())
        }
        Command::Backup { file } => {
            let cfg = load_optional_config(cli.config.as_deref(), &cli.overrides)?;
            let db_path = resolve_db_path(cli.db.as_deref(), cfg.as_ref())?;
            let timeout = cfg.map_or(DEFAULT_BUSY_TIMEOUT, |cfg| cfg.storage.busy_timeout);
            // Exit status 4 when the copy failed its check (OPS-031).
            admin::backup(&db_path, &file, timeout, &mut io::stdout().lock()).map_err(Failure::from)?;
            Ok(())
        }
        Command::CheckDatabase { file } => {
            let cfg = load_optional_config(cli.config.as_deref(), &cli.overrides)?;
            let timeout = cfg.map_or(DEFAULT_BUSY_TIMEOUT, |cfg| cfg.storage.busy_timeout);
            // Exit status 4 for a damaged file, 1 for one that can't be read (OPS-031).
            admin::check_database_file(&file, timeout, &mut io::stdout().lock()).map_err(Failure::from)?;
            Ok(())
        }
        Command::CheckContent(args) => {
            let overrides: Vec<_> = cli.overrides.iter().map(OsString::as_os_str).collect();
            let cfg = cli
                .config
                .as_deref()
                .map(|path| ServerConfig::load_for_content_check(path, &overrides))
                .transpose()
                .map_err(|err| chain(&err))?;
            let _log_guard = init_admin_logging(cfg.as_ref())?;
            let content_cfg = resolve_content_config(args, cfg.as_ref())?;
            let mut stdout = io::stdout().lock();
            if let Some(cfg) = cfg {
                admin::run_check_content_with_war(&content_cfg, &cfg.war, &mut stdout)
            } else {
                admin::run_check_content(&content_cfg, &mut stdout)
            }
            .map_err(|err| chain(&err))?;
            Ok(())
        }
        Command::Reload => Ok(run_live(&cli, "reload", &Request::Reload {})?),
        Command::ReloadNotices => Ok(run_live(&cli, "reload-notices", &Request::ReloadNotices {})?),
        Command::Notice { ref text } => {
            Ok(run_live(&cli, "notice", &Request::Notice { text: text.clone() })?)
        }
        Command::Shutdown { countdown } => Ok(run_live(
            &cli,
            "shutdown",
            &Request::Shutdown {
                countdown_secs: countdown.map(|countdown| countdown.as_secs()),
            },
        )?),
        Command::War { world, ref action } => {
            let request = match *action {
                WarAction::Open { war, minutes } => Request::WarOpen { war, minutes, world },
                WarAction::Close { war } => Request::WarClose { war, world },
                WarAction::List => Request::WarList { world },
            };
            Ok(run_live(&cli, "war", &request)?)
        }
        Command::World {
            action: WorldAction::Status { id, status },
        } => Ok(run_live(
            &cli,
            "world status",
            &Request::WorldStatus { world: id, status },
        )?),
        Command::Status { json } => {
            let cfg = load_optional_config(cli.config.as_deref(), &cli.overrides)?;
            let target = LiveTarget::resolve(cfg.as_ref(), cli.db.as_deref(), cli.socket.as_deref())
                .ok_or_else(|| missing_live_target("status"))?;
            let response = target.send(&Request::Status {})?;
            let mut stdout = io::stdout().lock();
            Ok(if json {
                let report = response
                    .status
                    .ok_or_else(|| "the server answered without a status report".to_owned())?;
                let text = serde_json::to_string_pretty(&report).map_err(|err| chain(&err))?;
                writeln!(stdout, "{text}").map_err(|err| chain(&err))
            } else {
                stdout
                    .write_all(response.output.as_bytes())
                    .map_err(|err| chain(&err))
            }?)
        }
        Command::Account { action } => {
            let cfg = load_optional_config(cli.config.as_deref(), &cli.overrides)?;
            let _log_guard = init_admin_logging(cfg.as_ref())?;
            let command = if matches!(action, AccountAction::List) {
                AdminCommand::ReadOnly
            } else {
                AdminCommand::AccountWrite
            };
            let ctx =
                match open_admin_context(cfg.as_ref(), cli.db.as_deref(), cli.socket.as_deref(), command)? {
                    Opened::Offline(ctx) => ctx,
                    Opened::Live(target) => {
                        if let AccountAction::Create {
                            name,
                            generate_password: true,
                            ..
                        } = action
                        {
                            return Ok(create_generated_live(&target, cfg.as_ref(), name)?);
                        }
                        let mut stdin = io::stdin().lock();
                        let request = account_request(action, &mut stdin)?;
                        return Ok(target.run(&request)?);
                    }
                };
            let mut stdout = io::stdout().lock();
            let mut stdin = io::stdin().lock();
            match action {
                AccountAction::Create {
                    name,
                    generate_password: true,
                    ..
                } => {
                    admin::account::create_generated(&ctx, &name, &mut stdout).map_err(|err| chain(&err))?;
                }
                AccountAction::Create {
                    name,
                    password_file,
                    generate_password: false,
                } => {
                    admin::account::create(&ctx, &name, password_file.as_deref(), &mut stdin, &mut stdout)
                        .map_err(|err| chain(&err))?;
                }
                AccountAction::List => {
                    admin::account::list(&ctx, &mut stdout).map_err(|err| chain(&err))?;
                }
                AccountAction::SetPassword { name, password_file } => {
                    admin::account::set_password(
                        &ctx,
                        &name,
                        password_file.as_deref(),
                        &mut stdin,
                        &mut stdout,
                    )
                    .map_err(|err| chain(&err))?;
                }
                AccountAction::Ban { name, until, reason } => {
                    admin::account::ban(&ctx, &name, until.as_deref(), reason.as_deref(), &mut stdout)
                        .map_err(|err| chain(&err))?;
                    // Offline: no session exists to disconnect (ACC-006 holds at the next login).
                }
                AccountAction::Unban { name } => {
                    admin::account::unban(&ctx, &name, &mut stdout).map_err(|err| chain(&err))?;
                }
                AccountAction::SetGm { name, level } => {
                    admin::account::set_gm(&ctx, &name, level, &mut stdout).map_err(|err| chain(&err))?;
                }
            }
            Ok(())
        }
        Command::Mall { action } => {
            let cfg = load_optional_config(cli.config.as_deref(), &cli.overrides)?;
            let _log_guard = init_admin_logging(cfg.as_ref())?;
            let request = action.request();
            match open_admin_context(
                cfg.as_ref(),
                cli.db.as_deref(),
                cli.socket.as_deref(),
                AdminCommand::AccountWrite,
            )? {
                Opened::Live(target) => Ok(target.run(&request)?),
                Opened::Offline(ctx) => {
                    let Request::Mall {
                        account,
                        adjustment,
                        reason,
                    } = request
                    else {
                        return Err("invalid mall command".to_owned().into());
                    };
                    let output =
                        cs_server::mall::admin::stopped(&ctx, cfg.as_ref(), &account, adjustment, reason)
                            .map_err(|error| chain(&error))?;
                    Ok(write!(io::stdout().lock(), "{output}").map_err(|error| chain(&error))?)
                }
            }
        }
        Command::Clan { world, action } => run_social_admin(
            &cli.config,
            &cli.overrides,
            &cli.db,
            &cli.socket,
            world,
            Some(action),
        ),
        Command::Mail {
            world,
            action: MailAction::Purge,
        } => run_social_admin(&cli.config, &cli.overrides, &cli.db, &cli.socket, world, None),
        Command::Report { world, action } => {
            let request = match action {
                ReportAction::List => ModerationRequest::ReportList { world },
                ReportAction::Close { id, reason } => ModerationRequest::ReportClose { id, reason, world },
            };
            run_moderation(&cli.config, &cli.overrides, &cli.db, &cli.socket, request)
        }
        Command::Moderation {
            world,
            action: ModerationAction::List { history },
        } => run_moderation(
            &cli.config,
            &cli.overrides,
            &cli.db,
            &cli.socket,
            ModerationRequest::ModerationList { history, world },
        ),
        Command::Character { action } => {
            if let Some(request) = character_moderation(&action) {
                return run_moderation(&cli.config, &cli.overrides, &cli.db, &cli.socket, request);
            }
            let cfg = load_optional_config(cli.config.as_deref(), &cli.overrides)?;
            let _log_guard = init_admin_logging(cfg.as_ref())?;
            let command = match action {
                CharacterAction::List { .. } => AdminCommand::ReadOnly,
                CharacterAction::Rename { .. } => AdminCommand::Rename,
                CharacterAction::Move { zone, .. } => AdminCommand::Move(zone),
                CharacterAction::Restore { .. } => AdminCommand::Restore,
                CharacterAction::Mute { .. }
                | CharacterAction::Release { .. }
                | CharacterAction::History { .. } => {
                    return Err("internal error: moderation commands are handled separately"
                        .to_owned()
                        .into());
                }
            };
            let ctx =
                match open_admin_context(cfg.as_ref(), cli.db.as_deref(), cli.socket.as_deref(), command)? {
                    Opened::Offline(ctx) => ctx,
                    Opened::Live(target) => return Ok(target.run(&character_request(action)?)?),
                };
            let mut stdout = io::stdout().lock();
            match action {
                CharacterAction::List {
                    world,
                    all_worlds,
                    account,
                    include_deleted,
                } => {
                    let opts = ListCharactersOptions {
                        world,
                        all_worlds,
                        account_name: account.as_deref(),
                        include_deleted,
                    };
                    admin::character::list(&ctx, &opts, &mut stdout).map_err(|err| chain(&err))?;
                }
                CharacterAction::Rename {
                    character,
                    new_name,
                    world,
                    by_id,
                } => {
                    admin::character::rename(&ctx, &character, &new_name, world, by_id, &mut stdout)
                        .map_err(|err| chain(&err))?;
                }
                CharacterAction::Move {
                    character,
                    zone,
                    x,
                    y,
                    z,
                    heading,
                    world,
                    by_id,
                } => {
                    admin::character::move_character(
                        &ctx,
                        &character,
                        zone,
                        [x, y, z],
                        heading,
                        world,
                        by_id,
                        &mut stdout,
                    )
                    .map_err(|err| chain(&err))?;
                }
                CharacterAction::Restore {
                    character,
                    slot,
                    world,
                    by_id,
                } => {
                    admin::character::restore(&ctx, &character, slot, world, by_id, &mut stdout)
                        .map_err(|err| chain(&err))?;
                }
                CharacterAction::Mute { .. }
                | CharacterAction::Release { .. }
                | CharacterAction::History { .. } => {}
            }
            Ok(())
        }
    }
}

/// The GM-012 request of a `character mute|release|history` command.
fn character_moderation(action: &CharacterAction) -> Option<ModerationRequest> {
    Some(match action {
        CharacterAction::Mute {
            character,
            minutes,
            reason,
            world,
        } => ModerationRequest::CharacterMute {
            character: character.clone(),
            minutes: *minutes,
            reason: reason.clone(),
            world: *world,
        },
        CharacterAction::Release { character, world } => ModerationRequest::CharacterRelease {
            character: character.clone(),
            world: *world,
        },
        CharacterAction::History {
            character,
            since,
            until,
            kinds,
            json,
            world,
        } => ModerationRequest::CharacterHistory {
            character: character.clone(),
            since: since.clone(),
            until: until.clone(),
            kinds: kinds.clone(),
            json: *json,
            world: *world,
        },
        _ => return None,
    })
}

/// A GM-012 moderation command: through the running server's status socket while it holds the
/// database, on the database otherwise; audited either way.
fn run_moderation(
    config: &Option<PathBuf>,
    overrides: &[OsString],
    db: &Option<PathBuf>,
    socket: &Option<PathBuf>,
    request: ModerationRequest,
) -> Result<(), Failure> {
    let cfg = load_optional_config(config.as_deref(), overrides)?;
    let _log_guard = init_admin_logging(cfg.as_ref())?;
    let command = request.describe();
    let result: Result<(), Failure> = (|| match open_admin_context(
        cfg.as_ref(),
        db.as_deref(),
        socket.as_deref(),
        AdminCommand::AccountWrite,
    )? {
        Opened::Live(target) => Ok(target.run(&Request::Moderation(request))?),
        Opened::Offline(ctx) => {
            let path = resolve_db_path(db.as_deref(), cfg.as_ref())?;
            let mut stdout = io::stdout().lock();
            Ok(admin::moderation::run(&ctx, &path, &request, None, &mut stdout)?)
        }
    })();
    tracing::info!(event = cs_server::logging::ADMIN_COMMAND_EVENT, actor = "local operator", %command, ok = result.is_ok(), error = ?result.as_ref().err().map(|failure| &failure.message), "moderation admin command");
    result
}

fn run_social_admin(
    config: &Option<PathBuf>,
    overrides: &[OsString],
    db: &Option<PathBuf>,
    socket: &Option<PathBuf>,
    world: Option<u16>,
    action: Option<admin::social::ClanCommand>,
) -> Result<(), Failure> {
    let cfg = load_optional_config(config.as_deref(), overrides)?;
    let _log_guard = init_admin_logging(cfg.as_ref())?;
    let world = world.unwrap_or_else(|| cfg.as_ref().map_or(1, ServerConfig::default_world_id));
    let request = action.map_or(Request::MailPurge { world }, |action| Request::Clan {
        action,
        world,
    });
    let command = request.describe();
    let result: Result<(), Failure> = (|| {
        let ctx = match open_admin_context(
            cfg.as_ref(),
            db.as_deref(),
            socket.as_deref(),
            AdminCommand::AccountWrite,
        )? {
            Opened::Offline(ctx) => ctx,
            Opened::Live(target) => return Ok(target.run(&request)?),
        };
        let output = match request {
            Request::Clan { action, .. } => {
                admin::social::stopped_clan(&ctx, cfg.as_ref(), world, &action).map(|lines| lines.join("\n"))
            }
            _ => admin::social::stopped_mail_purge(&ctx, cfg.as_ref(), world)
                .map(|count| format!("processed {count} expired letters")),
        }
        .map_err(|error| chain(&error))?;
        Ok(writeln!(io::stdout().lock(), "{output}").map_err(|error| chain(&error))?)
    })();
    tracing::info!(event = cs_server::logging::ADMIN_COMMAND_EVENT, actor = "local operator", %command, ok = result.is_ok(), error = ?result.as_ref().err().map(|failure| &failure.message), "social admin command");
    result
}

fn load_optional_config(
    config_path: Option<&std::path::Path>,
    overrides: &[OsString],
) -> Result<Option<ServerConfig>, String> {
    let Some(path) = config_path else {
        return Ok(None);
    };
    let override_refs: Vec<&std::ffi::OsStr> = overrides.iter().map(OsString::as_os_str).collect();
    ServerConfig::load(Some(path), &override_refs)
        .map(Some)
        .map_err(|err| chain(&err))
}

/// Starts an administrative command's log. Its lines go through the log queues too; the guard
/// writes out what is queued when the command's arm drops it, before the process exits, also
/// when the command fails or panics (ARCH-120).
fn init_admin_logging(cfg: Option<&ServerConfig>) -> Result<cs_server::logging::ServerLog, String> {
    // OPS-033: the audit lines of an admin command go to the server's `<file_prefix>-audit` files.
    let (settings, audit) = cfg.map_or_else(
        || {
            let settings = LogSettings {
                queue_lines: config::DEFAULT_LOG_QUEUE_LINES,
                ..LogSettings::default()
            };
            (
                settings,
                cs_server::logging::AuditSettings::queue_only(config::DEFAULT_AUDIT_QUEUE_LINES),
            )
        },
        |c| (c.log.to_platform_for_admin(), c.log.audit()),
    );
    let log = cs_server::logging::init(&settings, &audit).map_err(|err| chain(&err))?;
    // GM-003 (Q-1700): an offline command's audit lines name the OS user, as a status socket
    // command's line names the caller's uid and process.
    log.name_operator(cs_server::admin::OsUser::current().audit_fields());
    Ok(log)
}

fn resolve_db_path(db_flag: Option<&std::path::Path>, cfg: Option<&ServerConfig>) -> Result<PathBuf, String> {
    if let Some(path) = db_flag {
        return Ok(path.to_path_buf());
    }
    if let Some(cfg) = cfg {
        return Ok(cfg.storage.path.clone());
    }
    Err("expected --config <file> or --db <path>".to_owned())
}

/// Where an admin command runs: on the database, or on the running server that locks it.
enum Opened {
    Offline(Box<AdminContext>),
    Live(LiveTarget),
}

fn open_admin_context(
    cfg: Option<&ServerConfig>,
    db_flag: Option<&Path>,
    socket_flag: Option<&Path>,
    command: AdminCommand,
) -> Result<Opened, Failure> {
    let path = resolve_db_path(db_flag, cfg)?;
    match AdminContext::open(&path, cfg, command) {
        Ok(ctx) => Ok(Opened::Offline(Box::new(ctx))),
        // SRV-002, SRV-031: a running server holds the run lock; send it the command.
        Err(err) if err.is_locked() => LiveTarget::resolve(cfg, db_flag, socket_flag)
            .map(Opened::Live)
            .ok_or_else(|| {
                format!(
                    "{err}, and its status socket is disabled; pass --socket <path> to send the command to the running server"
                )
                .into()
            }),
        // ARCH-093 (Q-1690): "run `cs-server migrate` first", exit 2.
        Err(err) => Err(err.into()),
    }
}

fn missing_live_target(command: &str) -> String {
    format!(
        "{command} needs --config <file>, --db <path> or --socket <path> to find the running server's status socket (or the configured [server] status_socket is disabled)"
    )
}

fn run_live(cli: &Cli, command: &str, request: &Request) -> Result<(), String> {
    let cfg = load_optional_config(cli.config.as_deref(), &cli.overrides)?;
    let target = LiveTarget::resolve(cfg.as_ref(), cli.db.as_deref(), cli.socket.as_deref())
        .ok_or_else(|| missing_live_target(command))?;
    target.run(request)
}

/// A running server's status socket.
struct LiveTarget {
    path: PathBuf,
    timeout: Duration,
    command_timeout: Duration,
}

impl LiveTarget {
    /// `--socket` wins; otherwise the configured socket. A default socket lives next to the
    /// database, so `--db` alone (or `--db` with a configuration that keeps the default) finds
    /// the socket of the server running on that database.
    fn resolve(
        cfg: Option<&ServerConfig>,
        db_flag: Option<&Path>,
        socket_flag: Option<&Path>,
    ) -> Option<Self> {
        let path = match (socket_flag, cfg, db_flag) {
            (Some(socket), _, _) => socket.to_path_buf(),
            (None, Some(cfg), Some(db)) if cfg.server.status_socket_follows_storage => {
                default_status_socket(db)
            }
            (None, Some(cfg), _) => cfg.server.status_socket.clone()?,
            (None, None, Some(db)) => default_status_socket(db),
            (None, None, None) => return None,
        };
        Some(Self {
            path,
            timeout: cfg.map_or(DEFAULT_SOCKET_TIMEOUT, |cfg| cfg.server.status_socket_timeout),
            command_timeout: cfg.map_or(DEFAULT_COMMAND_TIMEOUT, |cfg| cfg.server.status_command_timeout),
        })
    }

    fn send(&self, request: &Request) -> Result<cs_server::ops::protocol::Response, String> {
        let response = client::send(&self.path, request, self.timeout, self.command_timeout)
            .map_err(|err| chain(&err))?;
        if response.ok {
            Ok(response)
        } else {
            Err(response
                .error
                .unwrap_or_else(|| "the server refused the command".to_owned()))
        }
    }

    /// Sends an admin command and prints what it printed on the server.
    fn run(&self, request: &Request) -> Result<(), String> {
        let response = self.send(request)?;
        io::stdout()
            .lock()
            .write_all(response.output.as_bytes())
            .map_err(|err| chain(&err))
    }
}

fn account_request(action: AccountAction, stdin: &mut impl io::BufRead) -> Result<Request, String> {
    let password = |file: Option<PathBuf>, stdin: &mut _| {
        admin::read_password(file.as_deref(), stdin)
            .map(Password::new)
            .map_err(|err| chain(&err))
    };
    Ok(match action {
        AccountAction::Create {
            name, password_file, ..
        } => Request::AccountCreate {
            password: password(password_file, stdin)?,
            name,
        },
        AccountAction::SetPassword { name, password_file } => Request::AccountSetPassword {
            password: password(password_file, stdin)?,
            name,
        },
        AccountAction::Ban { name, until, reason } => Request::AccountBan { name, until, reason },
        AccountAction::Unban { name } => Request::AccountUnban { name },
        AccountAction::SetGm { name, level } => Request::AccountSetGm { name, level },
        AccountAction::List => return Err("account list reads the database directly".to_owned()),
    })
}

/// `account create <name> --generate-password` on a running server: the password is made up
/// here, under the configured rules (the defaults without `--config`), sent like a typed one,
/// and printed once after the server's answer. The server never sees that it was generated.
fn create_generated_live(
    target: &LiveTarget,
    cfg: Option<&ServerConfig>,
    name: String,
) -> Result<(), String> {
    let rule = cfg
        .map(|cfg| cfg.login.account_rules.password.clone())
        .unwrap_or_default();
    let (request, password) =
        admin::account::generated_create_request(name, &rule).map_err(|err| chain(&err))?;
    target.run(&request)?;
    admin::account::print_generated_password(&password, &mut io::stdout().lock()).map_err(|err| chain(&err))
}

fn character_request(action: CharacterAction) -> Result<Request, String> {
    Ok(match action {
        CharacterAction::Rename {
            character,
            new_name,
            world,
            by_id,
        } => Request::CharacterRename {
            character,
            new_name,
            world,
            by_id,
        },
        CharacterAction::Move {
            character,
            zone,
            x,
            y,
            z,
            heading,
            world,
            by_id,
        } => Request::CharacterMove {
            character,
            zone,
            position: [x, y, z],
            heading,
            world,
            by_id,
        },
        CharacterAction::Restore {
            character,
            slot,
            world,
            by_id,
        } => Request::CharacterRestore {
            character,
            slot,
            world,
            by_id,
        },
        CharacterAction::List { .. } => {
            return Err("character list reads the database directly".to_owned());
        }
        CharacterAction::Mute { .. } | CharacterAction::Release { .. } | CharacterAction::History { .. } => {
            return Err("moderation commands are sent as their own requests".to_owned());
        }
    })
}

fn resolve_content_config(
    args: CheckContentArgs,
    cfg: Option<&ServerConfig>,
) -> Result<ContentConfig, String> {
    let mut content = match cfg {
        Some(cfg) => cfg.content.clone(),
        None => {
            let path = args
                .path
                .clone()
                .ok_or_else(|| "check-content requires --config <file> or --path <release>".to_owned())?;
            let realm: RealmId = args
                .realm
                .as_deref()
                .unwrap_or("local")
                .parse()
                .map_err(|err| format!("invalid --realm: {err}"))?;
            let channel: Channel = args
                .channel
                .as_deref()
                .unwrap_or("live")
                .parse()
                .map_err(|err| format!("invalid --channel: {err}"))?;
            ContentConfig {
                path,
                release_dir: None,
                realm,
                channel,
                realm_file: args.realm_file.clone(),
                limits: ContentLimits::default(),
                script: cs_script::ScriptConfig::default(),
            }
        }
    };
    if let Some(path) = args.path {
        if content.release_dir.is_some() {
            content.release_dir = Some(path);
        } else {
            content.path = path;
        }
    }
    if let Some(realm) = args.realm {
        content.realm = realm.parse().map_err(|err| format!("invalid --realm: {err}"))?;
    }
    if let Some(channel) = args.channel {
        content.channel = channel
            .parse()
            .map_err(|err| format!("invalid --channel: {err}"))?;
    }
    if let Some(realm_file) = args.realm_file {
        content.realm_file = Some(realm_file);
    }
    Ok(content)
}
