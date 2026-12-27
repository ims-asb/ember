on run argv
  set what to item 1 of argv
  tell application "System Events"
    set p to first process whose bundle identifier is "com.hackclub.ember-tracker"
    set frontmost of p to true
    delay 1
    set out to ""
    repeat with e in (entire contents of window 1 of p)
      set r to ""
      set n to ""
      set v to ""
      try
        set r to role of e as text
      end try
      try
        set n to name of e as text
      end try
      try
        set v to value of e as text
      end try
      if what is "dump" then
        if r is "AXStaticText" or r is "AXButton" or r is "AXTextField" then set out to out & r & " " & n & " " & v & linefeed
      else if r is "AXButton" and n is what then
        click e
        return "clicked " & what
      end if
    end repeat
    if what is "dump" then return out
    return "NO BUTTON " & what
  end tell
end run
