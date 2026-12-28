from _c1 import expect
refused = lambda r: "SyntaxError" in str(r) or "URIError" in str(r)
expect(31007, [
    ("letter U+0122", r"""function(){return JSON.parse('"\\\u0122"')}""", refused),
    ("+ in \\u", r"""function(){return JSON.parse('"\\u+12a"')}""", refused),
    ("+ in a URI", "function(){return decodeURIComponent('%+5')}", refused),
])
