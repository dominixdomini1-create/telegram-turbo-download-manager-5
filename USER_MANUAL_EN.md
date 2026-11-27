# User Manual — Telegram Turbo Download Manager (V10 RC)

1. **Sign In:** Enter your Telegram `API ID`, `API Hash` (from my.telegram.org), and phone number (`+20...`). Click **Send Login Code**, enter the 5-digit code, and enter your 2FA cloud password if enabled. Your session is encrypted with Windows DPAPI.
2. **Browse & Download:** Open **Telegram Browser**, click **Refresh Chats**, select a chat/channel, and click **Download** on any document attachment.
3. **Adaptive Turbo Speed:** By default, the app uses up to 12 global workers dynamically rebalanced across active files (1 file = up to 12 workers, 2 files = 6/6, 3 files = 4/4/4) while automatically respecting Telegram `FLOOD_WAIT` limits.
4. **Pause, Resume & Crash Recovery:** Partial downloads are saved safely with CRC-32 manifests and resume automatically after pause or app restart.
5. **Known Scope:** Supports Telegram document attachments on standard DCs (DC1–DC5). CDN-redirected files and QR login are not supported in V10 RC.
