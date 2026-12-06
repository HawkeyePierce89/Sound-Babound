-- The Sound-Babound Mic driver install's elevation wrapper: the privileged
-- run handler, which follows the shared handlers
-- (driver-install.applescript). argv is <transaction> <source> <manifest>;
-- the transaction runs with the `system` profile, as root, after the
-- administrator authorization prompt. @DRIVER_PROMPT@ is replaced by the
-- prompt's text, as an AppleScript string, before the script runs.
on run argv
	try
		set output to do shell script build_command({item 1 of argv, "system", item 2 of argv, item 3 of argv}) with administrator privileges with prompt "@DRIVER_PROMPT@" without altering line endings
		return "SBOSA1 ok" & linefeed & output
	on error errMsg number errNum
		return classify(errNum, errMsg)
	end try
end run
