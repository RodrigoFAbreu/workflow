#!/usr/bin/env python3
"""Regenerates the golden vectors: for each NAME, NAME.in.json is the input
text and NAME.out.json is what Python's json.loads + json.dumps(indent=2,
ensure_ascii=False) + "\\n" writes. Run: python3 generate.py (Python 3.14)."""
import json
import pathlib

here = pathlib.Path(__file__).parent
vectors = {
    "nested": '{"a":{"b":[1,[2,[3,{"c":null}]],{"d":true,"e":false}],"f":"x"},"g":[]}',
    "empties": '{"o":{},"a":[],"n":[[],{}],"s":""}',
    "scalars": '[true,false,null,0,-1,7,"s"]',
    "escapes": '{"q":"say \\"hi\\" \\\\ \\/ \\n\\r\\t\\b\\f","back":"C:\\\\dir\\\\x","k\\"ey":1}',
    "c0-controls": json.dumps({"c": "".join(chr(i) for i in range(0x20))}),
    "c0-escaped-forms": '{"c":"\\u0000\\u0001\\u001f\\u001F\\u0008\\u000a\\u000c\\u000d\\u0009"}',
    "del-and-line-separators": '{"v":"a\\u007fb\\u2028c\\u2029d","raw":"\u007f\u2028\u2029"}',
    "non-ascii": '{"arrow":"\u2192 \u2014 caf\u00e9","emoji":"\U0001F600","pair":"\\ud83d\\ude00","k\u00e9y":"\u00fc"}',
    "big-ints": '[10000000000000000000000,-10000000000000000000000,9223372036854775808,-9223372036854775809,18446744073709551616]',
    "minus-zero": '[-0,0,-0,{"z":-0}]',
    "digits-4300": '[' + '9' * 4300 + ',-' + '1' + '0' * 4299 + ']',
    "duplicate-keys": '{"a":1,"b":2,"a":3,"c":{"x":1,"x":2,"y":0,"x":9}}',
    "key-order": '{"z":1,"a":2,"m":{"y":1,"b":2},"B":3}',
    "whitespace": ' \t\r\n{ "a" :\n[ 1 , 2 ] }\n\n',
}
for name, text in vectors.items():
    (here / f"{name}.in.json").write_bytes(text.encode("utf-8"))
    out = (json.dumps(json.loads(text), indent=2, ensure_ascii=False) + "\n").encode("utf-8")
    (here / f"{name}.out.json").write_bytes(out)
print(len(vectors), "vectors")
