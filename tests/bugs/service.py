import re
from lab import *
unit = open(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))) + "/installer/kalkidb.service").read()
want = ["CapabilityBoundingSet=", "PrivateTmp=true", "PrivateDevices=true", "ProtectKernelTunables=true", "RestrictAddressFamilies=", "RestrictNamespaces=true", "MemoryDenyWriteExecute=true", "SystemCallFilter="]
missing = [w for w in want if not re.search("^" + w, unit, re.M)]
optional = "EnvironmentFile=-" in unit
verdict(missing or optional, f"starts without its settings file: {optional}; not there: {missing}")
