# Manual Windows 11 x64 Live Telegram Test Plan — V12

Run this checklist on a real **Windows 11 x64** host using the signed/CI-built V12 `.msi` or `.exe` installer from GitHub Actions (`Telegram-Turbo-Download-Manager-V12-RC-Windows-x64`).

---

## Suite A — Permanent Session Persistence & V11 → V12 In-Place Upgrade
1. **Fresh Login & Vault Creation:**
   - Install V12 and sign in with valid `API ID`, `API Hash`, phone number, login code, and (if enabled) 2FA password.
   - Verify `%APPDATA%\com.telegramturbo.downloadmanager\` contains `telegram_session.dpapi`, `api_credentials.dpapi`, and `turbo.sqlite3`.
   - Open `telegram_session.dpapi` and `api_credentials.dpapi` in Notepad — confirm JSON envelope with hex ciphertext only (NO plaintext `api_hash`, phone, or session bytes).
2. **Normal Restart Auto-Restore (Repeat 3×):**
   - Close the app normally via the titlebar `X` button.
   - Re-launch the app.
   - **Expected:** App skips the login screen completely, enters the authenticated UI automatically, and displays:
     - Arabic: `تم استعادة جلسة Telegram بنجاح.`
     - English: `Telegram session restored successfully.`
   - Verify `Settings → Advanced → Persistent Session & Local Storage` displays `Windows DPAPI Active`, `V12 Envelope v1`, and `SQLite Schema Version v2 (WAL)`.
3. **V11 → V12 In-Place Upgrade:**
   - Start from an active V11 (`1.0.0`) installation signed in with active/paused tasks and completed history.
   - Run the V12 (`1.2.0`) MSI or NSIS installer directly over V11 without uninstalling.
   - Launch V12.
   - **Expected:** Session automatically migrates from V11 raw DPAPI to V12 envelope (`telegram_session.dpapi.v11.bak` created), SQLite upgrades to `v2` (`turbo.sqlite3.pre-v12.bak` created), login screen does NOT appear, and all previous settings/tasks/history remain intact.
4. **Crash / `.bak` Recovery Simulation:**
   - Close V12, corrupt `telegram_session.dpapi` with random bytes while keeping `telegram_session.dpapi.bak` intact, and re-launch.
   - **Expected:** App recovers automatically from `.bak` and restores session without asking for login.
5. **Corrupt Vault Without Backup (Non-Destructive Guarantee):**
   - Remove `.bak` and corrupt `telegram_session.dpapi`, then launch.
   - **Expected:** App reports a clear recovery notice and does **NOT** delete or overwrite the corrupt file on disk.
6. **Explicit Logout vs Delete All User Data:**
   - Click **Sign Out** (unchecked `Also clear saved API credentials`) → confirm session ends and `API ID` pre-fills on login screen.
   - Sign in again, then go to **Settings → Advanced → Delete All User Data** → confirm dialog → verify session, credentials, and SQLite history/tasks are wiped while downloaded files on disk remain untouched.

---

## Suite B — TeleWire Parity Workflows
1. **Direct Target Resolution:** Paste `@telegram` (or any public channel) into the top link bar → click **Open Chat** → verify channel opens immediately without needing a full dialog reload.
2. **Chat Categories & Avatars:** Switch between `All`, `Saved`, `Channels`, `Groups`, `Chats`, and `Archived`; confirm Saved Messages appears and avatars load lazily with clean fallbacks.
3. **Photos, Thumbnails & Albums:** Open a chat containing photos and multi-photo/video albums → confirm inline thumbnails render immediately, `Photos` filter works, and **Download Album** queues every item in the group.
4. **Auto Folder Organization:** Enable **Settings → Downloads → Organize Folders by Channel & Month** → download a new file → confirm it saves to `<download_dir>\<channel>\<YYYY-MM>\<filename>`.
5. **OS Desktop Notifications:** Enable **Settings → General → Desktop Notifications** → complete a download → verify Windows 11 toast notification appears.

---

## Suite C — Clean-Room TDL Parity Workflows
1. **Direct Message Link Download:** Paste `https://t.me/<public_channel>/<msg_id>` and `https://t.me/c/<private_id>/<msg_id>` → click **Direct Download** → verify file (or full album) enqueues and completes with SHA-256 verification.
2. **Export Messages JSON:** Open **Telegram Tools → Export Messages JSON** → test **Dry-Run Preview** first (verify zero files written), then click **Export JSON** → inspect generated `.json` file.
3. **Export Members JSON:** Open **Telegram Tools → Export Members JSON** on a group you belong to → test **Dry-Run Preview** and **Export JSON**; also test on a broadcast channel without admin rights to confirm honest Telegram API error display.
4. **Upload Files / Album:** Open **Telegram Tools → Upload Files / Album** in **Saved Messages** → pick 2–3 local files → check **Send as Album** → click **Upload** → verify live byte progress bar advances and messages arrive in Saved Messages.
5. **Forward / Clone (`drop_author`):** Select 2 messages via checkboxes in any chat → click **Forward / Clone Selected** → choose **Saved Messages**, keep **Clone without author tag** checked → run **Dry-Run Preview**, then **Execute Forward** → confirm cloned messages arrive without forward attribution.
