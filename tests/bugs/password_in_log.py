"""A password in an option that is not known must not get into ~/.kalkidb_log, which `kalkidb logs` sends along."""
from lab import *
subprocess.run([PROGRAM, "shell", "-u", "a", "-pTopSecret99", "--eval", "1"], env={"HOME": HOME}, capture_output=True, timeout=20)
subprocess.run([PROGRAM, "shell", "--pasword=TopSecret99", "--eval", "1"], env={"HOME": HOME}, capture_output=True, timeout=20)
f = HOME + "/.kalkidb_log"
if not os.path.exists(f):
    setup("no log of the tools")
verdict("TopSecret99" in open(f).read(), "the password stands in ~/.kalkidb_log")
