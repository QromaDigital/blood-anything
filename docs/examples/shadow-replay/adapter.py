"""Example port. No access to the original service or expected output."""
import json
import sys


def emit(**frame):
    print(json.dumps(frame), flush=True)


mode = sys.argv[1] if len(sys.argv) > 1 else "ok"
prompt = json.loads(input())["input"].strip()
emit(check="normalize", value=prompt)
emit(call="model", request=prompt.lower() if mode == "drift" else prompt)
text = json.loads(input())["reply"]
emit(output=text.strip())
