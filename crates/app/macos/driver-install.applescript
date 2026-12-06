-- The Sound-Babound Mic driver install's elevation wrapper: the shared
-- handlers. The app runs
--
--   /usr/bin/osascript - <transaction> <source> <manifest>
--
-- with a cleared environment and this text, followed by the privileged run
-- handler (driver-install-run.applescript), on stdin. <transaction> is the
-- root transaction's text (driver-install.sh), <source> the bundled
-- SoundBaboundMic.driver and <manifest> the manifest text built into the
-- app. The tests put a non-privileged run handler after these handlers.
--
-- The run handler returns exactly one header line (see
-- crates/app/src/install/driver.rs):
--
--   SBOSA1 ok                 then the transaction's stdout
--   SBOSA1 cancelled          the prompt was cancelled (-128, -60006)
--   SBOSA1 denied <n>         the authorization was denied (-60005, -60007)
--   SBOSA1 error <n> <message> any other error, on one line
--
-- Plain ASCII on purpose: the text goes to osascript on stdin.

-- The shell command that runs the transaction (item 1 of argv) with the
-- rest of argv as its arguments, every value through `quoted form of`:
--
--   /usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin LC_ALL=C
--     /bin/bash -p -c <transaction> sound-babound-driver-install <args...>
--
-- `env -i` changes no uid. bash runs with -p so that it never resets the
-- effective uid to the real one when the two differ. It is bash by its own
-- path, never /bin/sh: /bin/sh may select dash, which has no -p.
on build_command(argv)
	set command to "/usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin LC_ALL=C /bin/bash -p -c " & quoted form of (item 1 of argv) & " sound-babound-driver-install"
	repeat with i from 2 to count of argv
		set command to command & " " & quoted form of (item i of argv)
	end repeat
	return command
end build_command

-- `message` on one line: every line break becomes a space.
on one_line(message)
	set saved to AppleScript's text item delimiters
	set AppleScript's text item delimiters to {return & linefeed, return, linefeed}
	set parts to text items of (message as text)
	set AppleScript's text item delimiters to " "
	set flat to parts as text
	set AppleScript's text item delimiters to saved
	return flat
end one_line

-- The header line for the error `errNum` with `errMsg`.
on classify(errNum, errMsg)
	if errNum is -128 or errNum is -60006 then return "SBOSA1 cancelled"
	if errNum is -60005 or errNum is -60007 then return "SBOSA1 denied " & errNum
	return "SBOSA1 error " & errNum & " " & one_line(errMsg)
end classify
