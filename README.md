# win-wa-logger

A Windows 10/11 Rust desktop notification logger that captures incoming **WhatsApp Desktop** and **WhatsApp Web** toast notifications in real time via `UserNotificationListener` and stores them in a local SQLite database (`whatsapp_logs.db`), preserving messages even if the sender later deletes them.

## Features

- Captures both **WhatsApp Desktop** and **WhatsApp Web** (Chrome, Edge, Firefox, Brave, etc.) toast notifications.
- Built-in local web dashboard at **`http://127.0.0.1:8080`** with live search, sender filtering, card/table views, one-click copy, and 3-second auto-refresh.
- Deduplicates by Windows `notif_id` and persists every new message immediately to SQLite (`whatsapp_logs.db` in WAL mode for concurrent reads/writes).
- Cleanly formats group chat notifications (sender and group name) and strips browser origin footers (`web.whatsapp.com`).
- Built-in CLI inspection with `--list` and `--search <query>`.
- Includes a Windows Sparse Package (`AppxManifest.xml`, `Assets/`, `register_package.ps1`) so the binary receives the required Windows Package Identity for `UserNotificationListener`.

## Prerequisites

- **Windows 10 (version 2004 / build 19041+)** or **Windows 11**
- **Rust toolchain** (`cargo` / `rustc`)
- **Windows 10/11 SDK** (provides `makeappx.exe` and `signtool.exe` for building and signing the sparse MSIX package)

## Setup & Registration

1. **Build the release binary:**

   ```powershell
   cargo build --release
   ```

2. **Create the dev certificate, build & sign the sparse MSIX package, and register it:**

   ```powershell
   powershell -ExecutionPolicy Bypass -File .\register_package.ps1
   ```

   This script:
   - Creates (or reuses) a self-signed code-signing certificate (`CN=WinWaLoggerDev`) and trusts it in `Cert:\CurrentUser\Root`.
   - Packs `AppxManifest.xml` and `Assets\` into `target\win-wa-logger.msix` using `makeappx.exe` and signs it with `signtool.exe`.
   - Registers the sparse package pointing `-ExternalLocation` to `target\release`.

3. **Enable Notification Access in Windows Settings:**

   - Open **Settings -> Privacy & security -> Notifications** (Windows 11) or **Settings -> Privacy -> Notifications** (Windows 10).
   - Ensure **Notification access** is turned **On**.
   - Ensure **WhatsApp Notification Logger** is allowed (if prompted on first run, click **Allow**).
   - Make sure notifications are enabled for **WhatsApp** (and/or your browser for WhatsApp Web), and **Focus Assist / Do Not Disturb** does not suppress toast notifications.

## Usage

### Start the real-time logger & web dashboard

Run the registered release executable:

```powershell
.\target\release\win-wa-logger.exe
```

Or launch it and automatically open `http://127.0.0.1:8080` in your default browser:

```powershell
.\target\release\win-wa-logger.exe --open
```

Incoming WhatsApp messages will be printed to the terminal, saved to `whatsapp_logs.db` in the current directory, and streamed to the local dashboard at `http://127.0.0.1:8080`.

### Inspect saved messages

```powershell
# List the 50 most recent saved notifications
.\target\release\win-wa-logger.exe --list

# List the 20 most recent saved notifications
.\target\release\win-wa-logger.exe --list 20

# Search saved notifications by sender, message text, or app name
.\target\release\win-wa-logger.exe --search "meeting"

# Use a custom SQLite database path
.\target\release\win-wa-logger.exe --db "C:\path\to\whatsapp_logs.db" --list
```

## Database Schema

Stored in `whatsapp_logs.db` under table `notifications`:

| Column | Type | Description |
| --- | --- | --- |
| `id` | `INTEGER PRIMARY KEY AUTOINCREMENT` | Sequential record ID |
| `notif_id` | `INTEGER NOT NULL UNIQUE` | Unique Windows notification ID |
| `timestamp` | `TEXT NOT NULL` | Local capture timestamp (`YYYY-MM-DD HH:MM:SS`) |
| `app_name` | `TEXT NOT NULL` | Source application display name |
| `sender` | `TEXT NOT NULL` | Sender (and group name when applicable) |
| `message_body` | `TEXT NOT NULL` | Captured notification text |
