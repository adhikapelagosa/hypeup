# HypeUp

A multi-account uptime monitor written in Rust. Each account can monitor many websites,
and each account only sees its own monitors.

## Running locally

```powershell
copy .env.example .env    # once, then adjust the values if needed
cargo run
```

Open http://127.0.0.1:3000, create an account, and add your websites.
The SQLite database is created automatically at `data/hypeup.db`.

## Features

- Multiple accounts (sign up / sign in / sign out), passwords hashed with Argon2id
- Multiple websites per account, with a check interval from 30 seconds to 1 hour and a configurable timeout
- A website is **up** when its HTTP status is below 400; a failed check is retried once before it is marked **down**
- **Monitoring**: monitor list with search, status filter and sorting, a 24-hour bar per monitor,
  and account-wide numbers (current status, 24-hour uptime, incidents, MTBF)
- **Monitor detail**: current status, last check, 24-hour bars, uptime for 7 / 30 / 365 days,
  MTBF, a response-time chart, and the latest incidents
- **Incidents**: every incident with its root cause (timeout, DNS, refused, SSL, HTTP code, ...),
  with tabs, search, sorting, a per-monitor filter and pagination
- **Email alerts**: one email to the account owner when a website goes down, and one when it
  is back up (no repeats while it stays down). See "Email notifications" below
- "Check now", pause/resume, edit, and delete actions
- Uptime is computed from incident durations, so it stays accurate after old checks are
  deleted (set with `RETENTION_DAYS`)
- Glass-style interface with light and dark themes that follow the system setting;
  pages refresh themselves every 30 seconds
- Status pages, SLA, maintenance, team members and integrations are placeholders for now

## Project structure

| File | Contents |
|---|---|
| `src/main.rs` | Entry point: reads the config, opens the database, starts the checker and web server, defines the URL routes |
| `src/checker.rs` | Background checker: finds monitors that are due, sends HTTP requests, stores results, records incidents and their root cause |
| `src/handlers/mod.rs` | Shared page helpers, static files, and the "Under preparation" pages |
| `src/handlers/account.rs` | Sign in, sign up, sign out |
| `src/handlers/monitors.rs` | Monitor list, monitor detail, and create/edit/delete/pause/check actions |
| `src/handlers/incidents.rs` | Incident log with filters and pagination |
| `src/notify.rs` | Email sender: delivers queued notifications in order, with retries |
| `src/stats.rs` | Uptime, downtime, MTBF and the 24-hour bars |
| `src/chart.rs` | Server-rendered SVG response-time chart |
| `src/cause.rs` | Root-cause codes and their labels |
| `src/auth.rs` | Password hashing, login sessions (cookies), and `CurrentUser` for pages that require sign-in |
| `src/config.rs` | Reads settings from `.env` |
| `src/time.rs` | Time and duration formatting |
| `src/error.rs` | Error handling for handlers |
| `build.rs` | Makes Cargo rebuild when a migration file is added |
| `migrations/` | Database schema (SQL), applied automatically at startup. Never edit a migration that has already run: add a new file instead |
| `templates/` | HTML templates (Askama), checked at compile time. `app.html` is the sidebar layout, `icons.html` holds the icons |
| `static/` | Styles, logos and the Geist font (SIL Open Font License), embedded into the binary |

## Email notifications

Set `SMTP_HOST` and the other `SMTP_*` values in `.env` (see `.env.example`), plus
`APP_URL` for the links in the email. Without `SMTP_HOST`, alerts are skipped.

How it stays reliable:

- The email is queued in the **same database transaction** that opens or closes the incident,
  so a status change and its email can never get out of step, even if the app crashes.
  A database rule allows at most one "down" and one "up" email per incident.
- A failed check is retried once before the website counts as down.
- Before a website is marked down, HypeUp checks that **this server** is online
  (`CONNECTIVITY_CHECK_URLS`). If it is not, the result is ignored, so a network outage on
  the HypeUp server does not send a false alert for every website.
- If sending fails (SMTP down, wrong password), the email is retried after 1, 2, 5, 10 and 30
  minutes, then hourly, up to 10 attempts. Queued emails survive a restart.
- Emails for the same website are always sent in order. A "down" email still waiting when the
  website is already back is skipped: the "back up" email includes the whole outage.

For local testing, Laragon's Mailpit works: `SMTP_HOST=127.0.0.1`, `SMTP_PORT=1025`,
`SMTP_SECURITY=none`, then open http://localhost:8025.

## Configuration

See `.env.example` for every setting: database location, bind address, whether sign-up is
open, secure cookies, history retention, and the timezone used to display times.

## Building for a server

```powershell
cargo build --release
```

The result is a single file, `target/release/hypeup.exe` (Windows). Templates, CSS, and
migrations are built in, so no other folders need to be copied. For a Linux server, build on
the server itself (or cross-compile) to get a Linux binary.

## Deploying to a server

The `deploy/` folder holds everything for an Ubuntu server with Apache:

| File | Purpose |
|---|---|
| `deploy/deploy.sh` | Sends the committed code over SSH, builds it on the server, and restarts the service |
| `deploy/hypeup.service` | systemd service (runs as the `hypeup` user, can only write to `data/`) |
| `deploy/apache-vhost.conf` | Apache reverse proxy to `127.0.0.1:3100`; HTTPS is added with certbot |

Server layout (`/var/www/hypeup.dharma.co.id`): `hypeup` (the binary), `.env` (server settings,
not in git), `data/` (the database), `source/` (the last deployed code and its build cache).

Deploy the latest commit:

```bash
DEPLOY_HOST=root@your-server ./deploy/deploy.sh
```

The first build on a small server takes several minutes; later builds reuse the cache.

## License

HypeUp is released under the [MIT License](LICENSE).
The bundled Geist font is licensed under the SIL Open Font License (`static/geist-OFL.txt`).
