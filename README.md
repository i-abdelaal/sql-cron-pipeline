# SQL Cron Pipeline

**English** | [العربية](README.ar.md)

**Run your SQL files by themselves, every day, at the time you choose.**
You set it up on simple screens. No commands to type.

![The job list: three scheduled jobs, with the one that failed shown first](assets/home.png)

## Start in 3 Steps

About 5 minutes.

1. **Download** the file for your computer:
   - [Windows](https://github.com/i-abdelaal/sql-cron-pipeline/releases/latest/download/sql-cron-pipeline-windows-x64.exe)
   - [Linux (64-bit)](https://github.com/i-abdelaal/sql-cron-pipeline/releases/latest/download/sql-cron-pipeline-linux-x64)
2. **Open it.** On Windows, double-click the file.
   On Linux, see [Starting on Linux](#starting-on-linux).
3. Press **Set up my first job** and answer the questions.

That one file is the whole program. Nothing to install. Put it on the computer
that should run the jobs.

> **Windows shows a blue "Windows protected your PC" box?**
> That is normal for a new program. Press **More info**, then **Run anyway**.

## What You Need

1. **Your database details:** the computer it is on, the database name, a user
   name and a password.
2. **Your SQL files**, in one folder.
3. **The database's own command-line program.** It normally comes with the
   database, and the setup finds it for you:

   | Database | Program |
   |---|---|
   | PostgreSQL | `psql` |
   | SQL Server | `sqlcmd` |
   | MySQL, MariaDB | `mysql` or `mariadb` |

## What It Does

**The name, in plain words.** Your files run in order, and each one can use the
results of the one before it: that is the *pipeline*. The computer's own
scheduler starts them at the set time: that is the *cron job*.

**Setting up**
- Seven short steps, one question each
- Paste a connection string and every box fills in, or type the details yourself
- Every job has its own connection and its own saved password
- "Test the connection" before anything is saved
- Any number of SQL files, in the order you want
- A warning when two jobs would run at the same time

**Running**
- Jobs keep running after you close the program
- If a file has an error, the whole run is undone (PostgreSQL and SQL Server)
- An email when a run fails, when it works, or both (optional)
- "Run now" for a one-off run

**Seeing what happened**
- The job that needs you is shown first, with the reason in plain words
- A timeline of today's runs
- The full log of every run, with the failing file and line marked

**Languages**
- English and Arabic. Arabic reads right to left. One button switches

### The setup, one question at a time

![Step 4 of 7: choosing the time and the days](assets/schedule.png)

### Connecting, from a connection string

Paste the connection string you already use and the boxes fill in.

![Step 3 of 7: the PostgreSQL boxes filled in from a pasted connection string](assets/connection.png)

A SQL Server string switches the job to SQL Server. `Integrated Security`
selects the Windows sign-in.

![Step 3 of 7: the SQL Server boxes filled in, with the Windows sign-in selected](assets/connection-sql-server.png)

### In Arabic

![The job list in Arabic, right to left](assets/home-arabic.png)

## Good to Know

- Jobs only run while the computer is switched on. On Windows you also need to
  be signed in.
- Closing the program does not stop your jobs. Open it again to see how they went.
- Nothing is sent anywhere except to your own database, and to your mail
  provider if you switch on email reports.
- Your jobs, their logs and the saved passwords are kept in a folder called
  `.sql_pipeline` inside your home folder. Keep that folder private.
- MySQL and MariaDB stop at the error, but they cannot undo "create", "alter"
  or "drop" commands.

## Starting on Linux

Open a terminal in the folder with the file and type:

```bash
chmod +x sql-cron-pipeline-linux-x64
./sql-cron-pipeline-linux-x64
```

It prints a link. Open the link in a web browser. Keep the terminal open while
you use the screens.

On a server you reach over SSH, it also prints one line to type on your own
computer, so the link works there.

## Something Not Working?

1. In the program, press **See the log** on the job. The failing file and line
   are marked, with the reason in plain words.
2. Still stuck? [Open an issue](https://github.com/i-abdelaal/sql-cron-pipeline/issues/new)
   and say three things: Windows or Linux, which database, and what the screen
   said.

Never paste a password into an issue.

<details>
<summary>On Windows, the program opened in my web browser, not in its own window</summary>

The window uses a part of Windows called WebView2. Windows 11 has it, and so
does an up-to-date Windows 10. Where it is missing, the program uses your web
browser. Everything works the same.

To choose the web browser on purpose, start the program with `--browser`.
</details>

## Prefer Plain Scripts?

You do not need the program at all. Two small scripts do the same job for
PostgreSQL, and you can read every line of them:

| Computer | Script |
|---|---|
| Windows | [`run_pipeline.bat`](run_pipeline.bat) |
| Linux, Mac | [`run_pipeline.sh`](run_pipeline.sh) |

1. Open the script in a text editor.
2. Read the guide at the top. It covers the settings, the schedule, the log and
   email reports.
3. Fill in your database details near the top and save.

For SQL Server, MySQL or MariaDB, use the program. It writes the right script
for you, and you can read that one too, in the `.sql_pipeline` folder.

## Updates

From version 1.1.0 the program updates itself. It looks for a newer version in
the background, downloads it, and checks that it really comes from this project.
Then a **Restart to update** button appears in the top bar. Nothing changes until
you press it, and your jobs are kept.

- It sends nothing about you, your jobs or your database.
- If the program sits in a folder it may not write to, the button says
  **Update available** and tells you where to download it instead.
- Start it with `--no-update` to switch this off.

Version 1.0.0 does not look for updates. Download the newest version once from
this page and put it in place of the old file. Your jobs are kept.

## Status

This is a first version.

- **Checked:** the Linux program against a real PostgreSQL. The Windows
  program's screens and job handling, with a stand-in for Task Scheduler.
- **Not checked yet:** a real SQL Server or MySQL, a real mail provider, and
  anything on a Mac.
- The Arabic wording has not been reviewed by a native reader.

Reports and fixes are welcome.

---

## For Developers

Everything below is for people who want to read or change the code.

<details>
<summary><b>Build from source</b></summary>

Needs [Rust](https://rustup.rs).

**On Windows**, `build.bat` makes both the Windows and the Linux file. For the
Linux one, type the first line once:

```bat
rustup target add x86_64-unknown-linux-musl
build.bat
```

**On Linux or Mac** (the Mac build is untested):

```bash
cd app
cargo build --release
```

The finished program is `app/target/release/sql-cron-pipeline`.

Build again after any change to `app/src`, `ui.html` or the two `run_pipeline`
scripts, because the finished program holds its own copy of them.

</details>

<details>
<summary><b>How it is built</b></summary>

One small Rust program does three things:

1. **Serves the screens.** A web server that listens only on this computer
   (`127.0.0.1`), protected by a key made fresh at every start. The screens are
   one file, `ui.html`, shared by every system.
2. **Writes the job.** For each job it fills in a copy of `run_pipeline.bat` or
   `run_pipeline.sh` and hands it to the computer's own scheduler.
3. **Reads the logs** the jobs leave behind and explains them.

```
├── README.md               # This page
├── README.ar.md            # This page in Arabic
├── LICENSE
├── build.bat               # Makes the Windows and Linux files
├── ui.html                 # The screens: layout, behaviour, English and Arabic text
├── run_pipeline.bat        # The plain script for Windows, also the pattern for every job
├── run_pipeline.sh         # The plain script for Linux and Mac, also the pattern for every job
├── assets/                 # Screenshots for this page
├── app/
│   ├── Cargo.toml          # The Rust package and its dependencies
│   ├── update.conf         # Where updates come from. Empty means no updates
│   ├── .cargo/config.toml  # Lets a Windows PC build the Linux file
│   └── src/
│       ├── main.rs         # Start-up, options, which system this is
│       ├── http.rs         # The local web server and its key
│       ├── window.rs       # The program's own window (Windows)
│       ├── jobs.rs         # Saved jobs, run history, reading the logs
│       ├── script.rs       # Turns a job into a filled-in run_pipeline script
│       ├── sched.rs        # Task Scheduler and cron
│       ├── clients.rs      # Finds psql, sqlcmd, mysql; tests a connection
│       ├── check.rs        # Checks what was typed on each step
│       ├── update.rs       # Looks for, verifies and installs a new version
│       ├── release.rs      # The publisher's helper: makes the key, signs a release
│       └── util.rs         # Small shared helpers
├── .editorconfig           # Editor conventions
└── .gitattributes          # Line endings: LF everywhere, CRLF for .bat
```

</details>

<details>
<summary><b>Publishing a release, and switching updates on</b></summary>

For whoever maintains the project.

1. Once: make your secret key and keep it **outside this folder**.
   ```bat
   sql-cron-pipeline-release new-key "%USERPROFILE%\sql_pipeline_release_key.txt"
   ```
   It prints a `public_key` line. Put that line in `app/update.conf`, together
   with this address:
   ```
   https://github.com/i-abdelaal/sql-cron-pipeline/releases/latest/download/latest.json
   ```
   (`sql-cron-pipeline-release.exe` is made by `build.bat`, next to the build's
   working files. `build.bat` prints where.)
2. For a new version: raise `version` in `app/Cargo.toml` and run `build.bat`.
   With the key file in place it also fills the folder `release` with the three
   files to upload: `latest.json`, `sql-cron-pipeline-windows-x64.exe` and
   `sql-cron-pipeline-linux-x64`.
3. On GitHub, create a new release and attach those three files. Programs
   already in use find the new version by themselves.

Without a key, attach the two programs under the same two names, so the
download links at the top of this page keep working.

Whoever has the key file can publish updates. Never share it and never commit it.

</details>

## Copyright

Copyright (c) Ibrahim Abdelaal ( https://github.com/i-abdelaal )

Released under the [BSD 3-Clause License](LICENSE).
