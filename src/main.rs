mod web;

use chrono::Local;
use rusqlite::{Connection, OpenFlags, params, params_from_iter, types::Value};
use serde::Serialize;
use std::collections::HashSet;
use std::env;
use std::io::{self, Write};
use std::process;
use std::thread;
use std::time::Duration;
use windows::UI::Notifications::Management::{
    UserNotificationListener, UserNotificationListenerAccessStatus,
};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds, UserNotification};

const DEFAULT_DB_PATH: &str = "whatsapp_logs.db";
const POLL_INTERVAL_MS: u64 = 600;
const DEFAULT_LIST_LIMIT: usize = 50;
const DEFAULT_WEB_LIMIT: usize = 500;
const MAX_WEB_LIMIT: usize = 5000;

#[derive(Debug, Clone, Serialize)]
pub struct NotificationRecord {
    pub id: i64,
    pub notif_id: u32,
    pub timestamp: String,
    pub app_name: String,
    pub sender: String,
    pub message_body: String,
}

#[derive(Debug, Serialize)]
pub struct DashboardStats {
    pub total_count: i64,
    pub senders: Vec<String>,
    pub latest_timestamp: Option<String>,
}

enum Command {
    Listen { open_browser: bool },
    List { limit: usize },
    Search { query: String },
    Help,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("Error: {err}");
        process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let (db_path, command) = parse_args(&args)?;

    let conn = init_db(&db_path)?;

    match command {
        Command::Help => {
            print_help();
        }
        Command::List { limit } => {
            list_notifications(&conn, limit)?;
        }
        Command::Search { query } => {
            search_notifications(&conn, &query)?;
        }
        Command::Listen { open_browser } => {
            listen_loop(&conn, &db_path, open_browser)?;
        }
    }

    Ok(())
}

fn parse_args(args: &[String]) -> Result<(String, Command), String> {
    let mut db_path = DEFAULT_DB_PATH.to_string();
    let mut command: Option<Command> = None;
    let mut open_browser = false;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                command = Some(Command::Help);
                i += 1;
            }
            "--open" => {
                open_browser = true;
                i += 1;
            }
            "--db" => {
                i += 1;
                if i >= args.len() {
                    return Err("--db requires a file path argument".to_string());
                }
                db_path = args[i].clone();
                i += 1;
            }
            "--list" => {
                let mut limit = DEFAULT_LIST_LIMIT;
                if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    if let Ok(parsed) = args[i + 1].parse::<usize>() {
                        limit = parsed;
                        i += 1;
                    }
                }
                command = Some(Command::List { limit });
                i += 1;
            }
            "--search" => {
                i += 1;
                if i >= args.len() {
                    return Err("--search requires a query string".to_string());
                }
                command = Some(Command::Search {
                    query: args[i].clone(),
                });
                i += 1;
            }
            other => {
                return Err(format!("Unknown argument: '{other}'. Use --help for usage."));
            }
        }
    }

    Ok((
        db_path,
        command.unwrap_or(Command::Listen { open_browser }),
    ))
}

fn print_help() {
    println!(
        "win-wa-logger - Windows WhatsApp Desktop & Web Notification Logger\n\n\
         USAGE:\n\
         \twin-wa-logger.exe [OPTIONS]\n\n\
         OPTIONS:\n\
         \t(no flags)           Start notification listener + web dashboard (http://127.0.0.1:8080)\n\
         \t--open               Open the web dashboard in your default browser on launch\n\
         \t--list [N]           List the latest N saved messages (default: {DEFAULT_LIST_LIMIT})\n\
         \t--search <QUERY>     Search saved messages by sender, body, or app name\n\
         \t--db <PATH>          Path to SQLite database (default: {DEFAULT_DB_PATH})\n\
         \t-h, --help           Show this help message"
    );
}

fn init_db(db_path: &str) -> rusqlite::Result<Connection> {
    let conn = Connection::open(db_path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA busy_timeout = 5000;
         PRAGMA synchronous = NORMAL;
         CREATE TABLE IF NOT EXISTS notifications (
             id           INTEGER PRIMARY KEY AUTOINCREMENT,
             notif_id     INTEGER NOT NULL UNIQUE,
             timestamp    TEXT NOT NULL,
             app_name     TEXT NOT NULL,
             sender       TEXT NOT NULL,
             message_body TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_notifications_timestamp ON notifications(timestamp);",
    )?;
    Ok(conn)
}

pub fn open_read_db(db_path: &str) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    Ok(conn)
}

fn escape_like_pattern(query: &str) -> String {
    let escaped = query
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

pub fn query_logs(
    conn: &Connection,
    search: Option<&str>,
    sender: Option<&str>,
    limit: Option<usize>,
) -> rusqlite::Result<Vec<NotificationRecord>> {
    let mut clauses: Vec<&str> = Vec::new();
    let mut bind_values: Vec<Value> = Vec::new();

    if let Some(q) = search.map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("(sender LIKE ? ESCAPE '\\' OR message_body LIKE ? ESCAPE '\\')");
        let pattern = escape_like_pattern(q);
        bind_values.push(Value::Text(pattern.clone()));
        bind_values.push(Value::Text(pattern));
    }

    if let Some(s) = sender.map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("sender = ?");
        bind_values.push(Value::Text(s.to_string()));
    }

    let effective_limit = limit.unwrap_or(DEFAULT_WEB_LIMIT).clamp(1, MAX_WEB_LIMIT) as i64;
    bind_values.push(Value::Integer(effective_limit));

    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", clauses.join(" AND "))
    };

    let sql = format!(
        "SELECT id, notif_id, timestamp, app_name, sender, message_body
         FROM notifications
         {where_sql}
         ORDER BY id DESC
         LIMIT ?"
    );

    let mut stmt = conn.prepare(&sql)?;
    let records = stmt
        .query_map(params_from_iter(bind_values), map_record)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(records)
}

pub fn query_stats(conn: &Connection) -> rusqlite::Result<DashboardStats> {
    let total_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM notifications", [], |row| row.get(0))?;

    let latest_timestamp: Option<String> = conn
        .query_row(
            "SELECT timestamp FROM notifications ORDER BY id DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .ok();

    let mut stmt = conn.prepare(
        "SELECT DISTINCT sender FROM notifications ORDER BY sender COLLATE NOCASE ASC",
    )?;
    let senders = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(DashboardStats {
        total_count,
        senders,
        latest_timestamp,
    })
}

fn load_existing_notif_ids(conn: &Connection) -> rusqlite::Result<HashSet<u32>> {
    let mut stmt = conn.prepare("SELECT notif_id FROM notifications")?;
    let rows = stmt.query_map([], |row| {
        let id: i64 = row.get(0)?;
        Ok(id as u32)
    })?;

    let mut ids = HashSet::new();
    for id in rows {
        ids.insert(id?);
    }
    Ok(ids)
}

fn insert_notification(
    conn: &Connection,
    notif_id: u32,
    timestamp: &str,
    app_name: &str,
    sender: &str,
    message_body: &str,
) -> rusqlite::Result<bool> {
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO notifications (notif_id, timestamp, app_name, sender, message_body)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![notif_id as i64, timestamp, app_name, sender, message_body],
    )?;
    Ok(inserted > 0)
}

fn list_notifications(conn: &Connection, limit: usize) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(
        "SELECT id, notif_id, timestamp, app_name, sender, message_body
         FROM (
             SELECT id, notif_id, timestamp, app_name, sender, message_body
             FROM notifications
             ORDER BY id DESC
             LIMIT ?1
         )
         ORDER BY id ASC",
    )?;

    let records = stmt
        .query_map(params![limit as i64], map_record)?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    if records.is_empty() {
        println!("No saved WhatsApp notifications found.");
        return Ok(());
    }

    println!("Showing {} saved notification(s):\n", records.len());
    for rec in records {
        print_record(&rec);
    }
    Ok(())
}

fn search_notifications(conn: &Connection, query: &str) -> rusqlite::Result<()> {
    let pattern = escape_like_pattern(query);

    let mut stmt = conn.prepare(
        "SELECT id, notif_id, timestamp, app_name, sender, message_body
         FROM notifications
         WHERE sender LIKE ?1 ESCAPE '\\'
            OR message_body LIKE ?1 ESCAPE '\\'
            OR app_name LIKE ?1 ESCAPE '\\'
         ORDER BY id ASC",
    )?;

    let records = stmt
        .query_map(params![pattern], map_record)?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    if records.is_empty() {
        println!("No notifications matched \"{query}\".");
        return Ok(());
    }

    println!("Found {} matching notification(s) for \"{query}\":\n", records.len());
    for rec in records {
        print_record(&rec);
    }
    Ok(())
}

fn map_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<NotificationRecord> {
    let notif_id: i64 = row.get(1)?;
    Ok(NotificationRecord {
        id: row.get(0)?,
        notif_id: notif_id as u32,
        timestamp: row.get(2)?,
        app_name: row.get(3)?,
        sender: row.get(4)?,
        message_body: row.get(5)?,
    })
}

fn print_record(rec: &NotificationRecord) {
    println!(
        "[#{id} | notif_id={notif_id}] {ts} ({app})\n  From: {sender}\n  Body: {body}\n",
        id = rec.id,
        notif_id = rec.notif_id,
        ts = rec.timestamp,
        app = rec.app_name,
        sender = rec.sender,
        body = rec.message_body.replace('\n', "\n        "),
    );
}

fn listen_loop(
    conn: &Connection,
    db_path: &str,
    open_browser: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let listener = match UserNotificationListener::Current() {
        Ok(l) => l,
        Err(err) => {
            print_access_troubleshooting(
                &format!("Failed to obtain UserNotificationListener::Current() ({err})."),
            );
            return Err(err.into());
        }
    };

    let access_status = match listener.RequestAccessAsync() {
        Ok(op) => match op.get() {
            Ok(status) => status,
            Err(err) => {
                print_access_troubleshooting(&format!(
                    "RequestAccessAsync() failed ({err})."
                ));
                return Err(err.into());
            }
        },
        Err(err) => {
            print_access_troubleshooting(&format!(
                "Unable to invoke RequestAccessAsync() ({err})."
            ));
            return Err(err.into());
        }
    };

    match access_status {
        UserNotificationListenerAccessStatus::Allowed => {}
        UserNotificationListenerAccessStatus::Denied => {
            print_access_troubleshooting("Notification listener access was DENIED by Windows.");
            return Err("Notification access denied".into());
        }
        UserNotificationListenerAccessStatus::Unspecified => {
            print_access_troubleshooting(
                "Notification listener access status is UNSPECIFIED (prompt dismissed or missing package identity).",
            );
            return Err("Notification access unspecified".into());
        }
        other => {
            print_access_troubleshooting(&format!(
                "Unexpected notification listener access status: {other:?}."
            ));
            return Err("Unexpected notification access status".into());
        }
    }

    web::spawn_dashboard_server(db_path.to_string())?;

    let mut seen_ids = load_existing_notif_ids(conn)?;
    let toast_binding_name = KnownNotificationBindings::ToastGeneric()?;

    println!("win-wa-logger is active.");
    println!("Dashboard running at {}", web::DASHBOARD_URL);
    println!("Database: {db_path} ({} existing WhatsApp records loaded)", seen_ids.len());
    println!("Listening for WhatsApp Desktop & WhatsApp Web notifications (every {POLL_INTERVAL_MS}ms)...");
    println!("Press Ctrl+C to stop.\n");
    let _ = io::stdout().flush();

    if open_browser {
        open_dashboard_in_browser(web::DASHBOARD_URL);
    }

    loop {
        match listener.GetNotificationsAsync(NotificationKinds::Toast) {
            Ok(op) => match op.get() {
                Ok(notifications) => {
                    let count = notifications.Size().unwrap_or(0);
                    for i in 0..count {
                        let Ok(notif) = notifications.GetAt(i) else {
                            continue;
                        };
                        if let Err(err) = process_notification(conn, &notif, &toast_binding_name, &mut seen_ids) {
                            eprintln!("[warn] Failed to process notification: {err}");
                        }
                    }
                }
                Err(err) => {
                    eprintln!("[warn] GetNotificationsAsync().get() failed: {err}");
                }
            },
            Err(err) => {
                eprintln!("[warn] GetNotificationsAsync() failed: {err}");
            }
        }

        thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
    }
}

fn process_notification(
    conn: &Connection,
    notif: &UserNotification,
    toast_binding_name: &windows::core::HSTRING,
    seen_ids: &mut HashSet<u32>,
) -> windows::core::Result<()> {
    let notif_id = notif.Id()?;
    if seen_ids.contains(&notif_id) {
        return Ok(());
    }

    let app_name = extract_app_name(notif);
    let raw_texts = extract_toast_texts(notif, toast_binding_name);

    // Mark as seen in-memory so non-WhatsApp toasts are not re-parsed on every poll.
    seen_ids.insert(notif_id);

    if !is_whatsapp_notification(&app_name, &raw_texts) {
        return Ok(());
    }

    let (sender, message_body) = parse_whatsapp_notification(&app_name, &raw_texts);
    if sender.is_empty() && message_body.is_empty() {
        return Ok(());
    }

    let timestamp = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    match insert_notification(conn, notif_id, &timestamp, &app_name, &sender, &message_body) {
        Ok(true) => {
            println!(
                "[{timestamp}] ({app_name}) {sender}: {body}",
                body = message_body.replace('\n', " | ")
            );
            let _ = io::stdout().flush();
        }
        Ok(false) => {
            // Already exists in SQLite (UNIQUE notif_id).
        }
        Err(err) => {
            eprintln!("[error] SQLite insert failed for notif_id={notif_id}: {err}");
        }
    }

    Ok(())
}

fn extract_app_name(notif: &UserNotification) -> String {
    if let Ok(app_info) = notif.AppInfo() {
        if let Ok(display_info) = app_info.DisplayInfo() {
            if let Ok(name) = display_info.DisplayName() {
                let s = name.to_string();
                if !s.trim().is_empty() {
                    return s;
                }
            }
        }
        if let Ok(aumid) = app_info.AppUserModelId() {
            let s = aumid.to_string();
            if !s.trim().is_empty() {
                return s;
            }
        }
    }
    "Unknown App".to_string()
}

fn extract_toast_texts(
    notif: &UserNotification,
    toast_binding_name: &windows::core::HSTRING,
) -> Vec<String> {
    let Ok(notification) = notif.Notification() else {
        return Vec::new();
    };
    let Ok(visual) = notification.Visual() else {
        return Vec::new();
    };
    let Ok(binding) = visual.GetBinding(toast_binding_name) else {
        return Vec::new();
    };
    let Ok(text_elements) = binding.GetTextElements() else {
        return Vec::new();
    };

    let count = text_elements.Size().unwrap_or(0);
    let mut texts = Vec::with_capacity(count as usize);
    for i in 0..count {
        if let Ok(elem) = text_elements.GetAt(i) {
            if let Ok(text) = elem.Text() {
                let trimmed = text.to_string().trim().to_string();
                if !trimmed.is_empty() {
                    texts.push(trimmed);
                }
            }
        }
    }
    texts
}

fn is_whatsapp_notification(app_name: &str, texts: &[String]) -> bool {
    if app_name.to_ascii_lowercase().contains("whatsapp") {
        return true;
    }
    texts
        .iter()
        .any(|t| t.to_ascii_lowercase().contains("whatsapp"))
}

fn is_web_attribution_line(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    lower == "whatsapp"
        || lower == "whatsapp web"
        || lower == "web.whatsapp.com"
        || lower == "whatsapp.com"
        || (lower.contains("web.whatsapp.com") && lower.len() <= 64)
}

fn parse_whatsapp_notification(app_name: &str, raw_texts: &[String]) -> (String, String) {
    // Drop pure origin/attribution lines (e.g. "web.whatsapp.com" added by Chrome/Edge)
    // when there are other meaningful text elements present.
    let filtered: Vec<&str> = raw_texts
        .iter()
        .map(String::as_str)
        .filter(|line| !is_web_attribution_line(line))
        .collect();

    let parts: Vec<&str> = if filtered.is_empty() {
        raw_texts.iter().map(String::as_str).collect()
    } else {
        filtered
    };

    match parts.len() {
        0 => (app_name.to_string(), String::new()),
        1 => ("WhatsApp".to_string(), parts[0].to_string()),
        2 => {
            let first = parts[0];
            let second = parts[1];

            // Handle "Sender @ Group Name" or "Group Name: Sender" if formatted in title,
            // otherwise treat first as sender/title and second as message body.
            if let Some((group_or_sender, rest)) = split_group_prefix(first) {
                if !group_or_sender.is_empty() && !rest.is_empty() {
                    return (format!("{group_or_sender} ({rest})"), second.to_string());
                }
            }

            (first.to_string(), second.to_string())
        }
        _ => {
            // Group notifications typically emit:
            //   parts[0] = Group Name
            //   parts[1] = Sender Name
            //   parts[2..] = Message body lines
            let group = parts[0];
            let sender = parts[1];
            let body = parts[2..].join("\n");
            (format!("{sender} [{group}]"), body)
        }
    }
}

fn split_group_prefix(title: &str) -> Option<(&str, &str)> {
    // WhatsApp sometimes formats group notifications as "Sender @ Group Name".
    if let Some((left, right)) = title.split_once(" @ ") {
        let l = left.trim();
        let r = right.trim();
        if !l.is_empty() && !r.is_empty() {
            return Some((l, r));
        }
    }
    None
}

fn open_dashboard_in_browser(url: &str) {
    if let Err(err) = process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn()
    {
        eprintln!("[warn] Failed to launch default browser for {url}: {err}");
    }
}

fn print_access_troubleshooting(reason: &str) {
    eprintln!("\n=== Notification Access Error ===");
    eprintln!("{reason}\n");
    eprintln!("Troubleshooting steps:");
    eprintln!("  1. Ensure the binary has Windows Package Identity via the sparse package:");
    eprintln!("       cargo build --release");
    eprintln!("       powershell -ExecutionPolicy Bypass -File .\\register_package.ps1");
    eprintln!("  2. Run the registered executable from target\\release\\win-wa-logger.exe");
    eprintln!("     (or launch \"WhatsApp Notification Logger\" from the Start Menu).");
    eprintln!("  3. Enable Notification Access in Windows Settings:");
    eprintln!("       Settings -> Privacy & security -> Notifications");
    eprintln!("       Turn ON \"Notification access\" and allow \"WhatsApp Notification Logger\".");
    eprintln!("  4. If Windows still blocks access, check Developer Mode / Sideloading:");
    eprintln!("       Settings -> System -> For developers -> Developer Mode (or Sideload apps).");
    eprintln!("=================================\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_whatsapp_desktop_and_web() {
        assert!(is_whatsapp_notification(
            "WhatsApp",
            &["Alice".into(), "Hello".into()]
        ));
        assert!(is_whatsapp_notification(
            "Google Chrome",
            &["Alice".into(), "Hello".into(), "web.whatsapp.com".into()]
        ));
        assert!(is_whatsapp_notification(
            "Microsoft Edge",
            &["WhatsApp Web".into(), "Bob".into(), "Ping".into()]
        ));
        assert!(!is_whatsapp_notification(
            "Google Chrome",
            &["GitHub".into(), "PR merged".into(), "github.com".into()]
        ));
    }

    #[test]
    fn parses_dm_web_and_group_formats() {
        let (sender, body) = parse_whatsapp_notification(
            "WhatsApp",
            &["Alice".into(), "Hey, are you free?".into()],
        );
        assert_eq!(sender, "Alice");
        assert_eq!(body, "Hey, are you free?");

        let (sender, body) = parse_whatsapp_notification(
            "Google Chrome",
            &["Bob".into(), "See you at 5".into(), "web.whatsapp.com".into()],
        );
        assert_eq!(sender, "Bob");
        assert_eq!(body, "See you at 5");

        let (sender, body) = parse_whatsapp_notification(
            "WhatsApp",
            &["Weekend Trip".into(), "Alice".into(), "Bringing snacks!".into()],
        );
        assert_eq!(sender, "Alice [Weekend Trip]");
        assert_eq!(body, "Bringing snacks!");

        let (sender, body) = parse_whatsapp_notification(
            "WhatsApp",
            &["Alice @ Weekend Trip".into(), "On my way".into()],
        );
        assert_eq!(sender, "Alice (Weekend Trip)");
        assert_eq!(body, "On my way");
    }

    #[test]
    fn sqlite_persists_and_deduplicates() {
        let conn = init_db(":memory:").expect("open in-memory db");
        assert!(
            insert_notification(
                &conn,
                42,
                "2026-12-12 20:45:00",
                "WhatsApp",
                "Alice",
                "Secret message"
            )
            .expect("first insert")
        );
        assert!(
            !insert_notification(
                &conn,
                42,
                "2026-12-12 20:45:01",
                "WhatsApp",
                "Alice",
                "Secret message"
            )
            .expect("duplicate notif_id ignored")
        );

        let ids = load_existing_notif_ids(&conn).expect("load ids");
        assert_eq!(ids.len(), 1);
        assert!(ids.contains(&42));
    }

    #[test]
    fn parses_cli_flags() {
        let (db, cmd) = parse_args(&[]).expect("default args");
        assert_eq!(db, DEFAULT_DB_PATH);
        assert!(matches!(cmd, Command::Listen { open_browser: false }));

        let (_, cmd) = parse_args(&["--open".into()]).expect("open args");
        assert!(matches!(cmd, Command::Listen { open_browser: true }));

        let (_, cmd) = parse_args(&["--list".into(), "15".into()]).expect("list args");
        assert!(matches!(cmd, Command::List { limit: 15 }));

        let (_, cmd) = parse_args(&["--search".into(), "invoice".into()]).expect("search args");
        match cmd {
            Command::Search { query } => assert_eq!(query, "invoice"),
            _ => panic!("expected Search command"),
        }
    }

    #[test]
    fn web_queries_filter_and_order_newest_first() {
        let temp_path = env::temp_dir().join(format!(
            "win_wa_logger_test_{}.db",
            std::process::id()
        ));
        let path_str = temp_path.to_string_lossy().to_string();
        let _ = std::fs::remove_file(&temp_path);

        let write_conn = init_db(&path_str).expect("init wal db");
        insert_notification(&write_conn, 1, "2026-12-16 10:00:00", "WhatsApp", "Alice", "First message").unwrap();
        insert_notification(&write_conn, 2, "2026-12-16 10:01:00", "Google Chrome", "Bob", "Lunch at noon?").unwrap();
        insert_notification(&write_conn, 3, "2026-12-16 10:02:00", "WhatsApp", "Alice", "Deleted secret").unwrap();

        let read_conn = open_read_db(&path_str).expect("open read-only wal db");

        let all = query_logs(&read_conn, None, None, None).expect("query all");
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].notif_id, 3);
        assert_eq!(all[2].notif_id, 1);

        let searched = query_logs(&read_conn, Some("secret"), None, None).expect("search q");
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].sender, "Alice");

        let by_sender = query_logs(&read_conn, None, Some("Bob"), None).expect("filter sender");
        assert_eq!(by_sender.len(), 1);
        assert_eq!(by_sender[0].message_body, "Lunch at noon?");

        let stats = query_stats(&read_conn).expect("stats");
        assert_eq!(stats.total_count, 3);
        assert_eq!(stats.senders, vec!["Alice", "Bob"]);
        assert_eq!(stats.latest_timestamp.as_deref(), Some("2026-12-16 10:02:00"));

        drop(read_conn);
        drop(write_conn);
        let _ = std::fs::remove_file(&temp_path);
        let _ = std::fs::remove_file(format!("{path_str}-wal"));
        let _ = std::fs::remove_file(format!("{path_str}-shm"));
    }
}
