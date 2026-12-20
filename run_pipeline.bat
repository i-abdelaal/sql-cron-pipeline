@echo off
rem ============================================================
rem  SQL CRON PIPELINE  (Windows version)
rem ============================================================
rem
rem  WHAT THIS DOES
rem  Runs every SQL file in one folder, one after the other.
rem  Each file can use the results of the one before it.
rem  If any file has an error, everything is undone, so the
rem  database is never left half-finished.
rem
rem  WHICH DATABASE
rem  Used by itself, this file is for PostgreSQL databases.
rem  For SQL Server, MySQL or MariaDB, open the program
rem  "SQL Cron Pipeline.exe" instead. It asks which database
rem  you use and prepares the right file for you.
rem
rem  HOW TO USE IT
rem
rem  Step 1. Make a folder called C:\sql
rem          Put this file and your SQL files in it.
rem          You can have any number of SQL files. Their names
rem          must end in .sql
rem          They run in name order, so start each name with a
rem          number to set the order. Example:
rem            01_extract_temp.sql
rem            02_transform_temp.sql
rem            03_publish_results.sql
rem          Always write two digits (01, 02 ... 10, 11), or
rem          file 10 will run before file 2.
rem
rem  Step 2. Find psql.exe on your computer. It is usually in
rem            C:\Program Files\PostgreSQL\NUMBER\bin
rem          Put that full path in the PSQL line below.
rem
rem  Step 3. Save the database password so nobody has to type it.
rem          Press Win+R, type  %APPDATA%  and press Enter.
rem          Make a folder there called  postgresql
rem          Inside it, make a text file called  pgpass.conf
rem          Put this one line in it, with your real password:
rem            localhost:5432:app_db:report_user:YOUR_PASSWORD
rem
rem  Step 4. Test it by hand: double-click this file.
rem          A black window opens and closes. That is normal.
rem          Everything is written to the log file instead.
rem
rem  Step 5. Check that it worked: open C:\sql\sql_pipeline.log
rem          "Done" at the end   = it worked.
rem          "FAILED" at the end = it did not work.
rem          See "READING THE LOG WHEN IT FAILS" further down.
rem
rem  Step 6. Make it run by itself every day.
rem          See "THE DAILY SCHEDULE" just below.
rem
rem  THE DAILY SCHEDULE: ON, OFF, AND WHAT TIME
rem  Open the Start menu, type  cmd  and press Enter.
rem  Then paste one of the lines below and press Enter.
rem
rem  - TURN IT ON: this runs it every day at 14:30.
rem      schtasks /Create /TN "SQL Cron Pipeline" /TR "C:\sql\run_pipeline.bat" /SC DAILY /ST 14:30
rem
rem  - SET THE TIME: paste the same line again with a new time
rem    and /F added at the end. Use the 24-hour clock, always
rem    with two digits for the hour, for example 02:00 or 23:45.
rem      schtasks /Create /TN "SQL Cron Pipeline" /TR "C:\sql\run_pipeline.bat" /SC DAILY /ST 09:15 /F
rem    The time is this computer's clock.
rem
rem  - TURN IT OFF for now:
rem      schtasks /Change /TN "SQL Cron Pipeline" /DISABLE
rem
rem  - TURN IT BACK ON:
rem      schtasks /Change /TN "SQL Cron Pipeline" /ENABLE
rem
rem  - REMOVE IT for good:
rem      schtasks /Delete /TN "SQL Cron Pipeline"
rem
rem  - CHECK what is set right now, without changing anything:
rem      schtasks /Query /TN "SQL Cron Pipeline"
rem
rem  If you prefer clicking: open the Start menu, type
rem  Task Scheduler, find "SQL Cron Pipeline" in the list, and
rem  right-click it to Disable, Enable, or open Properties
rem  to change the time.
rem  Note: it only runs while you are logged in to Windows.
rem
rem  ADDING OR REMOVING SQL FILES
rem  You do not need to edit this file.
rem  - To add a step: put a new .sql file in the folder, with a
rem    number at the start of its name to set its place.
rem  - To remove a step: take its file out of the folder.
rem  - To change the order: rename the files.
rem  Careful: EVERY .sql file in the folder is run. Do not keep
rem  drafts or backups ending in .sql in that folder.
rem  Do not use an exclamation mark in a file name.
rem
rem  READING THE LOG WHEN IT FAILS
rem  Open the log and go to the last "Start" line. After it:
rem  - "Will run" lines list the files that were found.
rem  - "##### Now running NAME #####" marks where each file
rem    begins.
rem  - Under each marker you see every SQL command as it runs,
rem    followed by its result, for example "INSERT 0 25"
rem    which means 25 rows added.
rem  - The line with the word ERROR is the problem. It names the
rem    file and the line number inside that file. The SQL command
rem    printed just above it is the one that failed.
rem  - The FAILED line ends the run and shows an exit code:
rem      3 = a SQL command had an error, the most common case
rem      2 = could not connect to the database
rem      1 = another problem, for example psql.exe or the
rem          SQL files were not found
rem  After a failure nothing is saved in the database.
rem  Fix the SQL file and run again.
rem  The log keeps every run, so it grows. Delete it now and
rem  then; a new one is made on the next run.
rem
rem  EMAIL REPORTS
rem  The script can email you after a run. This is off until
rem  you turn it on. You choose when it emails.
rem
rem  - TURN IT ON: fill in the email settings below the guide.
rem      MAIL_TO      who gets the email. For several people,
rem                   separate them with a comma, no spaces.
rem      MAIL_WHEN    when to email. Use one of these words:
rem                     fail    only when a run fails
rem                     always  after every run, with OK or
rem                             FAILED in the subject
rem      MAIL_FROM    the address the email is sent from
rem      SMTP_SERVER  your email provider's sending server
rem      SMTP_PORT    usually 587
rem      SMTP_SSL     yes for a secure connection. Leave as yes.
rem      SMTP_USER    the login name, usually the same address
rem                   as MAIL_FROM
rem    Example for a Gmail account:
rem      set "MAIL_TO=you@example.com"
rem      set "MAIL_WHEN=always"
rem      set "MAIL_FROM=myaccount@gmail.com"
rem      set "SMTP_SERVER=smtp.gmail.com"
rem      set "SMTP_PORT=587"
rem      set "SMTP_USER=myaccount@gmail.com"
rem    Your email provider's help pages list its server name.
rem
rem  - THE PASSWORD goes in its own file, not in this one.
rem    Press Win+R, type  %APPDATA%  and press Enter.
rem    Make a folder there called  sql_pipeline
rem    Inside it, make a text file called  mailpass.txt
rem    Put the password on the first line and save.
rem    Gmail, Outlook and many others will not accept your
rem    normal password here. They need an "app password",
rem    which you create in your email account's security page.
rem    The password is stored as plain text. Keep that file
rem    private.
rem
rem  - TURN IT OFF: make MAIL_TO empty again.
rem      set "MAIL_TO="
rem
rem  The email has the result and the last 40 lines of the
rem  log. Those lines include your SQL commands, so only send
rem  it to people who are allowed to see them.
rem  The log says "Email sent" or "Could not send email" with
rem  the reason, so you can tell which happened.
rem  To test it: set MAIL_WHEN to always, double-click this
rem  file, and see if the email arrives.
rem
rem  WHAT YOU MAY NEED TO CHANGE
rem  - The settings lines below the guide: where psql.exe is,
rem    where the SQL files are, where the log file goes, and
rem    the email settings.
rem  - The database details, in the settings lines:
rem      DB_HOST  the computer the database is on
rem      DB_PORT  the database port, usually 5432
rem      DB_USER  the database user name
rem      DB_NAME  the database name
rem
rem  IF SOMETHING GOES WRONG
rem  - "psql.exe was not found" in the log: the PSQL line
rem    below is wrong. See Step 2.
rem  - "password authentication failed" or "no password
rem    supplied" in the log: check Step 3.
rem  - "No .sql files found" in the log: check the SQLDIR line
rem    below and that the file names end in .sql
rem ============================================================

setlocal

set "PSQL=C:\Program Files\PostgreSQL\17\bin\psql.exe"
set "DB_HOST=localhost"
set "DB_PORT=5432"
set "DB_USER=report_user"
set "DB_NAME=app_db"
set "SQLDIR=C:\sql"
set "LOG=C:\sql\sql_pipeline.log"

rem Email settings. Leave MAIL_TO empty for no email.
set "MAIL_TO="
set "MAIL_WHEN=fail"
set "MAIL_FROM="
set "SMTP_SERVER="
set "SMTP_PORT=587"
set "SMTP_SSL=yes"
set "SMTP_USER="
set "SMTP_PASSFILE=%APPDATA%\sql_pipeline\mailpass.txt"

setlocal EnableDelayedExpansion
set "RC=1"

call :stamp
echo === Start: %NOW% === >> "%LOG%"

rem Stop early with a clear message if psql.exe is not where PSQL says.
if not exist "%PSQL%" echo psql.exe was not found at "%PSQL%" - see Step 2 >> "%LOG%"
if not exist "%PSQL%" goto fail

rem >>> run block
rem Collect every .sql file in the folder, in name order.
rem For each file: print a marker in the log, then run the file.
set "SQLFILES="
for /f "delims=" %%F in ('dir /b /a-d /on "%SQLDIR%\*.sql" 2^>nul') do (
  echo Will run: !SQLDIR!\%%F >> "%LOG%"
  set SQLFILES=!SQLFILES! -c "\echo ##### Now running %%F #####" -f "%SQLDIR%\%%F"
)

if not defined SQLFILES echo No .sql files found in !SQLDIR! >> "%LOG%"
if not defined SQLFILES goto fail

rem -e writes each SQL command to the log as it runs.
rem -w means: never stop to ask for a password.
"%PSQL%" -h "%DB_HOST%" -p "%DB_PORT%" -U "%DB_USER%" -d "%DB_NAME%" -w ^
  -v ON_ERROR_STOP=1 ^
  --single-transaction ^
  -e ^
  !SQLFILES! >> "%LOG%" 2>&1
set "RC=%errorlevel%"
rem <<< run block

if not "%RC%"=="0" goto fail

call :stamp
echo === Done: %NOW% === >> "%LOG%"
if /i "%MAIL_WHEN%"=="always" call :sendmail "SQL pipeline OK"
exit /b 0

rem Every failure ends up here: write the FAILED line, then
rem send the email.
:fail
call :stamp
echo === FAILED with exit code %RC%: %NOW% === >> "%LOG%"
call :sendmail "SQL pipeline FAILED with exit code %RC%"
exit /b %RC%

rem Emails the last 40 lines of the log. Does nothing if
rem MAIL_TO is empty. The subject is passed in.
:sendmail
if not defined MAIL_TO exit /b 0
set "MAIL_SUBJECT=%~1 on %COMPUTERNAME%"
powershell -NoProfile -Command "try { [Net.ServicePointManager]::SecurityProtocol = 'Tls12'; $p = @{ To = ($env:MAIL_TO -split ','); From = $env:MAIL_FROM; SmtpServer = $env:SMTP_SERVER; Port = [int]$env:SMTP_PORT; Subject = $env:MAIL_SUBJECT; Body = ((Get-Content -LiteralPath $env:LOG -Tail 40) -join [Environment]::NewLine); ErrorAction = 'Stop' }; if ($env:SMTP_SSL -eq 'yes') { $p.UseSsl = $true }; if ($env:SMTP_USER) { $pw = (Get-Content -LiteralPath $env:SMTP_PASSFILE -TotalCount 1 -ErrorAction Stop).Trim(); $p.Credential = New-Object Management.Automation.PSCredential($env:SMTP_USER, (ConvertTo-SecureString $pw -AsPlainText -Force)) }; Send-MailMessage @p; 'Email sent to ' + $env:MAIL_TO } catch { 'Could not send email: ' + $_.Exception.Message }" >> "%LOG%" 2>&1
exit /b 0

rem Puts the date and time in NOW, written the same way on every
rem computer, for example 2026-12-20T14:30:00
:stamp
set "NOW=%date% %time%"
for /f "delims=" %%T in ('powershell -NoProfile -Command "Get-Date -Format s" 2^>nul') do set "NOW=%%T"
exit /b 0
