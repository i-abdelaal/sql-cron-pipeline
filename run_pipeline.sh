#!/usr/bin/env bash
# ============================================================
#  SQL CRON PIPELINE  (Linux / Mac version)
# ============================================================
#
#  WHAT THIS DOES
#  Runs every SQL file in one folder, one after the other.
#  Each file can use the results of the one before it.
#  If any file has an error, everything is undone, so the
#  database is never left half-finished.
#
#  WHICH DATABASE
#  Used by itself, this file is for PostgreSQL databases.
#  For SQL Server, MySQL or MariaDB, open the program
#  "sql-cron-pipeline-linux-x64" instead. It asks which database
#  you use and prepares the right file for you.
#
#  HOW TO USE IT
#
#  Step 1. Put this file and your SQL files in /opt/sql
#          You can have any number of SQL files. Their names
#          must end in .sql
#          They run in name order, so start each name with a
#          number to set the order. Example:
#            01_extract_temp.sql
#            02_transform_temp.sql
#            03_publish_results.sql
#          Always write two digits (01, 02 ... 10, 11), or
#          file 10 will run before file 2.
#
#  Step 2. Allow this file to be run. Type this once:
#            chmod +x /opt/sql/run_pipeline.sh
#
#  Step 3. Save the database password so nobody has to type it.
#          Type these two lines once (put in your real password):
#            echo "localhost:5432:app_db:report_user:YOUR_PASSWORD" >> ~/.pgpass
#            chmod 600 ~/.pgpass
#
#  Step 4. Test it by hand:
#            /opt/sql/run_pipeline.sh
#          You will see nothing on screen. That is normal.
#          Everything is written to the log file instead.
#
#  Step 5. Check that it worked:
#            tail -n 20 /var/log/sql_pipeline.log
#          "Done" at the end   = it worked.
#          "FAILED" at the end = it did not work.
#          See "READING THE LOG WHEN IT FAILS" further down.
#
#  Step 6. Make it run by itself every day.
#          See "THE DAILY SCHEDULE" just below.
#
#  THE DAILY SCHEDULE: ON, OFF, AND WHAT TIME
#  The schedule lives in a list called the crontab. To open it:
#            crontab -e
#  A text editor opens. Make your change, then save and close.
#
#  - TURN IT ON: add this line. It runs every day at 14:30.
#            30 14 * * * /opt/sql/run_pipeline.sh
#
#  - SET THE TIME: change the first two numbers on that line.
#    The first number is the minute, the second is the hour,
#    using the 24-hour clock. Leave the three stars as they are.
#            0 2 * * *     = every day at 02:00
#            15 9 * * *    = every day at 09:15
#            45 23 * * *   = every day at 23:45
#    The time is the server's clock. Type  date  to see it.
#
#  - TURN IT OFF for now: put a # at the start of the line.
#            # 30 14 * * * /opt/sql/run_pipeline.sh
#
#  - TURN IT BACK ON: remove the # again.
#
#  - REMOVE IT for good: delete the line.
#
#  - CHECK what is set right now, without changing anything:
#            crontab -l
#
#  ADDING OR REMOVING SQL FILES
#  You do not need to edit this file.
#  - To add a step: put a new .sql file in the folder, with a
#    number at the start of its name to set its place.
#  - To remove a step: take its file out of the folder.
#  - To change the order: rename the files.
#  Careful: EVERY .sql file in the folder is run. Do not keep
#  drafts or backups ending in .sql in that folder.
#
#  READING THE LOG WHEN IT FAILS
#  Open the log and go to the last "Start" line. After it:
#  - "Will run" lines list the files that were found.
#  - "##### Now running NAME #####" marks where each file
#    begins.
#  - Under each marker you see every SQL command as it runs,
#    followed by its result, for example "INSERT 0 25"
#    (25 rows added).
#  - The line with the word ERROR is the problem. It names the
#    file and the line number inside that file. The SQL command
#    printed just above it is the one that failed.
#  - The FAILED line ends the run and shows an exit code:
#      3 = a SQL command had an error (most common)
#      2 = could not connect to the database
#      1 = another problem, for example no SQL files found
#  After a failure nothing is saved in the database.
#  Fix the SQL file and run again.
#  The log keeps every run, so it grows. Delete it now and
#  then; a new one is made on the next run.
#
#  EMAIL REPORTS
#  The script can email you after a run. This is off until
#  you turn it on. You choose when it emails.
#  - TURN IT ON: put your address in the MAIL_TO line below.
#        MAIL_TO="you@example.com"
#    For several people, separate them with a comma, no spaces.
#        MAIL_TO="you@example.com,boss@example.com"
#  - CHOOSE WHEN: set the MAIL_WHEN line below to one of these.
#        MAIL_WHEN="fail"     email only when a run fails
#        MAIL_WHEN="always"   email after every run, with OK
#                             or FAILED in the subject
#  - TURN IT OFF: make MAIL_TO empty again.
#        MAIL_TO=""
#  The email has the result and the last 40 lines of the
#  log. Those lines include your SQL commands, so only send
#  it to people who are allowed to see them.
#  This uses the server's "mail" command, so the server must
#  be able to send mail. Test that once, with your address:
#        echo "test" | mail -s "test" you@example.com
#  If nothing arrives, look in your spam folder. If it is not
#  there either, ask whoever looks after the server to set up
#  outgoing mail.
#  The log says "Email sent" or "Could not send email", so
#  you can tell which happened.
#
#  WHAT YOU MAY NEED TO CHANGE
#  - The email settings: the MAIL_TO and MAIL_WHEN lines below.
#  - The folder holding the SQL files: the SQLDIR line below.
#  - The log file location: the LOG line below.
#  - Where psql is installed: the PSQL line below.
#  - The database details, in the lines below:
#      DB_HOST  the computer the database is on
#      DB_PORT  the database port, usually 5432
#      DB_USER  the database user name
#      DB_NAME  the database name
#
#  IF SOMETHING GOES WRONG
#  - "Permission denied" on the log file: change LOG below to
#    a folder you own, for example $HOME/sql_pipeline.log
#  - It asks for a password, or says "password authentication
#    failed": check Step 3.
#  - "No .sql files found" in the log: check the SQLDIR line
#    below and that the file names end in .sql
# ============================================================

set -euo pipefail

PSQL="/usr/bin/psql"
DB_HOST="localhost"
DB_PORT="5432"
DB_USER="report_user"
DB_NAME="app_db"
SQLDIR="/opt/sql"
LOG="/var/log/sql_pipeline.log"
MAIL_TO=""
MAIL_WHEN="fail"

exec >> "$LOG" 2>&1
echo "=== Start: $(date '+%Y-%m-%dT%H:%M:%S') ==="

# Emails the last 40 lines of the log. Does nothing if MAIL_TO is empty.
# The subject is passed in as $1.
send_email() {
  if [ -z "$MAIL_TO" ]; then
    return 0
  fi
  if ! command -v mail >/dev/null 2>&1; then
    echo "Could not send email: the mail command is not installed"
  elif tail -n 40 "$LOG" | mail -s "$1" "$MAIL_TO"; then
    echo "Email sent to $MAIL_TO"
  else
    echo "Could not send email to $MAIL_TO"
  fi
  return 0
}

# Runs when the script ends, whether it worked or not.
# On failure: write a FAILED line with the exit code and send the email.
# On success: send the email only if MAIL_WHEN is "always".
on_exit() {
  rc=$?
  if [ "$rc" -ne 0 ]; then
    echo "=== FAILED with exit code $rc: $(date '+%Y-%m-%dT%H:%M:%S') ==="
    send_email "SQL pipeline FAILED (exit code $rc) on $(hostname)"
  elif [ "$MAIL_WHEN" = "always" ]; then
    send_email "SQL pipeline OK on $(hostname)"
  fi
  exit "$rc"
}
trap on_exit EXIT

# >>> run block
# Collect every .sql file in the folder, in name order.
shopt -s nullglob
sql_files=("$SQLDIR"/*.sql)

if [ "${#sql_files[@]}" -eq 0 ]; then
  echo "No .sql files found in $SQLDIR"
  exit 1
fi

# For each file: print a marker in the log, then run the file.
psql_args=()
for f in "${sql_files[@]}"; do
  echo "Will run: $f"
  psql_args+=(-c "\\echo ##### Now running $(basename "$f") #####" -f "$f")
done

# -e writes each SQL command to the log as it runs.
# -w means: never stop to ask for a password (nobody is there to type it).
"$PSQL" -h "$DB_HOST" -p "$DB_PORT" -U "$DB_USER" -d "$DB_NAME" -w \
  -v ON_ERROR_STOP=1 \
  --single-transaction \
  -e \
  "${psql_args[@]}"
# <<< run block

echo "=== Done: $(date '+%Y-%m-%dT%H:%M:%S') ==="
