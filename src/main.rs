mod api;
mod config;
mod player;
mod secrets;
mod session;
mod tui;

use anyhow::{Context, Result, bail};
use api::Client;
use clap::{Parser, Subcommand};
use config::{Config, Paths};
use secrets::SystemKeyring;
use session::{Session, TokenLocation};
use std::io::{BufRead, Write};
use std::time::Duration;

/// A terminal client for Jellyfin.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Log in to a Jellyfin server and save the session.
    Login {
        /// Server URL, e.g. http://jellyfin.lan:8096 (asked for if omitted).
        #[arg(long)]
        server: Option<String>,
        /// Username (asked for if omitted).
        #[arg(long, short)]
        user: Option<String>,
        /// Log in with Quick Connect: approve a code from another signed-in device.
        #[arg(long, short, conflicts_with = "user")]
        quick_connect: bool,
    },
    /// Log out and revoke the saved session.
    Logout,
    /// Show the server and the logged-in user.
    Status,
    /// List your libraries.
    Libraries,
    /// Play an item by id (resumes where you left off).
    Play {
        /// The item id, e.g. from the web UI's URL.
        item_id: String,
    },
}

#[tokio::main]
async fn main() {
    if let Err(e) = run(Cli::parse()).await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    let paths = Paths::from_xdg()?;
    let mut config = Config::load_or_create(&paths)?;
    // Keyring calls may wait on an unlock prompt: they all happen here, in the
    // CLI flow, before the TUI takes the terminal.
    let store = SystemKeyring::from_env();
    match cli.command {
        Some(Command::Login {
            server,
            user,
            quick_connect,
        }) => login(&paths, &store, &mut config, server, user, quick_connect).await,
        Some(Command::Logout) => logout(&paths, &store, &config).await,
        Some(Command::Status) => status(&paths, &store, &config).await,
        Some(Command::Libraries) => libraries(&paths, &store, &config).await,
        Some(Command::Play { item_id }) => play(&paths, &store, &config, &item_id).await,
        None => match Session::load(&paths, &store).await? {
            Some(session) => {
                let client = client_for(&session, &config)?;
                tui::run(&config, &session, client, &paths.views_file).await
            }
            None => {
                println!("Not logged in. To get started:");
                println!("  jellyfin-tui login       log in to a server");
                println!("  jellyfin-tui --help      all commands");
                Ok(())
            }
        },
    }
}

fn prompt(label: &str, default: Option<&str>) -> Result<String> {
    match default {
        Some(d) => print!("{label} [{d}]: "),
        None => print!("{label}: "),
    }
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let line = line.trim();
    Ok(if line.is_empty() {
        default.unwrap_or("").to_string()
    } else {
        line.to_string()
    })
}

async fn login(
    paths: &Paths,
    store: &SystemKeyring,
    config: &mut Config,
    server: Option<String>,
    user: Option<String>,
    quick_connect: bool,
) -> Result<()> {
    let server = match server {
        Some(s) => s,
        None => prompt("Server URL", config.server_url.as_deref())?,
    };
    let client = Client::new(&server, &config.device_id)?;
    let info = client.public_info().await.context("checking the server")?;
    let version = info.version.as_deref().unwrap_or("unknown");
    println!(
        "Connected to {} (Jellyfin {version})",
        info.server_name.as_deref().unwrap_or("server")
    );
    if let Some(v) = info.version_tuple()
        && v < (10, 9)
    {
        eprintln!(
            "warning: Jellyfin {version} is older than 10.9 and is not supported; some features will fail"
        );
    }

    let auth = if quick_connect {
        let started = client.quick_connect_initiate().await?;
        println!("Quick Connect code: {}", started.code);
        println!(
            "Approve it in another Jellyfin app: Profile → Quick Connect. Waiting… (Ctrl+C to cancel)"
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if client
                .quick_connect_state(&started.secret)
                .await?
                .authenticated
            {
                break;
            }
            if tokio::time::Instant::now() > deadline {
                bail!("Quick Connect code expired; run login again");
            }
        }
        client
            .authenticate_with_quick_connect(&started.secret)
            .await?
    } else {
        let username = match user {
            Some(u) => u,
            None => prompt("Username", config.username.as_deref())?,
        };
        if username.is_empty() {
            bail!("username is required");
        }
        let password = rpassword::prompt_password("Password: ")?;
        client.authenticate_by_name(&username, &password).await?
    };

    let mut session = Session {
        server_url: client.base_url().to_string(),
        user_id: auth.user.id.clone(),
        user_name: auth.user.name.clone(),
        access_token: auth.access_token.clone(),
        token_store: TokenLocation::Keyring,
    };
    match session.save(paths, store).await? {
        None => println!("Access token stored in the OS keyring."),
        Some(reason) => println!(
            "Access token stored in {} (OS keyring not used: {reason}).",
            paths.session_file.display()
        ),
    }
    config.server_url = Some(session.server_url.clone());
    config.username = Some(auth.user.name.clone());
    config.save(paths)?;
    println!("Logged in as {}.", auth.user.name);
    Ok(())
}

/// A client authorized with the session's token.
fn client_for(session: &Session, config: &Config) -> Result<Client> {
    Ok(Client::new(&session.server_url, &config.device_id)?.with_token(&session.access_token))
}

/// The saved session plus a client authorized with it.
async fn session_client(
    paths: &Paths,
    store: &SystemKeyring,
    config: &Config,
) -> Result<(Session, Client)> {
    let Some(session) = Session::load(paths, store).await? else {
        bail!("not logged in; run `jellyfin-tui login`");
    };
    let client = client_for(&session, config)?;
    Ok((session, client))
}

async fn logout(paths: &Paths, store: &SystemKeyring, config: &Config) -> Result<()> {
    match Session::load(paths, store).await {
        Ok(None) => {
            println!("Not logged in.");
            return Ok(());
        }
        Ok(Some(session)) => {
            // Forget the token locally even if the server can't be reached.
            if let Err(e) = client_for(&session, config)?.logout().await {
                eprintln!("warning: could not revoke the session on the server: {e:#}");
            }
        }
        // No token to revoke with (e.g. the keyring entry is gone): still clean up.
        Err(e) => eprintln!("warning: could not revoke the session on the server: {e:#}"),
    }
    if let Some(warning) = Session::delete(paths, store).await? {
        eprintln!("warning: {warning}");
    }
    println!("Logged out.");
    Ok(())
}

async fn status(paths: &Paths, store: &SystemKeyring, config: &Config) -> Result<()> {
    let (session, client) = session_client(paths, store, config).await?;
    let info = client.public_info().await?;
    println!(
        "Server:  {} ({})",
        info.server_name.as_deref().unwrap_or("?"),
        session.server_url
    );
    println!(
        "Version: Jellyfin {}",
        info.version.as_deref().unwrap_or("?")
    );
    println!("User:    {}", session.user_name);
    match session.token_store {
        TokenLocation::Keyring => println!("Token:   keyring (OS keyring)"),
        TokenLocation::File => println!("Token:   file ({})", paths.session_file.display()),
    }
    Ok(())
}

async fn libraries(paths: &Paths, store: &SystemKeyring, config: &Config) -> Result<()> {
    let (session, client) = session_client(paths, store, config).await?;
    let views = client.user_views(&session.user_id).await?;
    if views.total_record_count == 0 {
        println!("No libraries visible to {}.", session.user_name);
    }
    for item in views.items {
        let kind = item.collection_type.or(item.item_type).unwrap_or_default();
        println!("{:<30} {kind}", item.name);
    }
    Ok(())
}

async fn play(paths: &Paths, store: &SystemKeyring, config: &Config, item_id: &str) -> Result<()> {
    use player::{PlayRequest, PlaybackEvent, PlayerOptions};
    let (session, client) = session_client(paths, store, config).await?;
    let item = client.playback_item(&session.user_id, item_id).await?;
    let request = PlayRequest::from_item(&session.user_id, &item)
        .with_max_bitrate(config.max_streaming_bitrate());
    match request.resume_ticks {
        Some(t) => println!(
            "Playing {} from {}",
            request.title,
            format_seconds(api::playback::ticks_to_seconds(t))
        ),
        None => println!("Playing {}", request.title),
    }
    let mut handle = player::spawn_playback(client, request, PlayerOptions::default());
    while let Some(event) = handle.events.recv().await {
        match event {
            PlaybackEvent::Starting { method, .. } => println!("Stream: {method}"),
            PlaybackEvent::Warning(e) => eprintln!("warning: {e}"),
            PlaybackEvent::Finished(_) | PlaybackEvent::Failed(_) => break,
            _ => {}
        }
    }
    let outcome = handle.task.await??;
    if let Some(e) = &outcome.error {
        eprintln!("mpv could not play the stream: {e}");
    }
    let position = format_seconds(api::playback::ticks_to_seconds(outcome.position_ticks));
    if outcome.reached_end {
        println!("Finished.");
    } else {
        println!("Stopped at {position}.");
    }
    if !outcome.stopped_reported {
        eprintln!("warning: the server was not told that playback stopped");
    }
    Ok(())
}

fn format_seconds(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}
