"""With enableTestCommands, only who has signed in and may do so sets fail points, and the start says what the parameter does."""
from lab import *
s = Server("--auth", "--setParameter", "enableTestCommands=true")
said = "enableTestCommands is kept but changes nothing" in s.log()
r = s.run({"configureFailPoint": "failCommand", "mode": "off"})
print("nobody is told:", r, "- called harmless in the log:", said)
verdict(r["ok"] == 1 or said, "fail points without a sign-in, or a log that calls them harmless")
