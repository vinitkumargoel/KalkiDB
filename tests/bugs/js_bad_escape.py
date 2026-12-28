"""JSON.parse and URI decoding must refuse escapes that are no escapes."""
from lab import *

refused = lambda r: str(r).startswith("ERROR") and "internal error" not in str(r)
expect([
    ("letter U+0122", r"""function(){return JSON.parse('"\\\u0122"')}""", refused),
    ("+ in \\u", r"""function(){return JSON.parse('"\\u+12a"')}""", refused),
    ("+ in a URI", "function(){return decodeURIComponent('%+5')}", refused),
    ("right ones", r"""function(){return JSON.parse('"\\u012a\\n"') + decodeURIComponent('%41')}""", "\u012a\nA"),
])
