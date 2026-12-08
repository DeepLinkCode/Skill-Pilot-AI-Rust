"""Export a scrubbed, reviewable transcript of a Copilot CLI session (events.jsonl) as Markdown.

Kept: user messages, assistant messages, tool names with shortened arguments, model changes and
compaction summaries. Dropped: tool results (may echo files or env), images, hooks, telemetry.
Scrubbed: absolute paths, emails, UUIDs and other long ids, IP addresses, secret values from .env,
bearer/API-key-looking strings, the local user name and machine name.
"""
import io, json, os, re, sys

EVENTS, ENV, OUT = sys.argv[1], sys.argv[2], sys.argv[3]
# Optional 4th argument: only export events at or after this ISO timestamp (e.g. one project's part of a session).
SINCE = sys.argv[4] if len(sys.argv) > 4 else ''

secrets = []
for line in io.open(ENV, encoding='utf-8-sig'):
    m = re.match(r'^\s*([A-Z0-9_]+)\s*=\s*(.*?)\s*$', line)
    if m and m.group(2) and len(m.group(2)) >= 6:
        k, v = m.group(1), m.group(2).strip('"\'')
        if any(s in k for s in ('SECRET', 'KEY', 'TOKEN', 'PASSWORD', 'CLIENT_ID', 'DOMAIN', 'DEMO_ACCOUNTS', 'TRUSTED_PROXIES', 'DATABASE_URL', 'AUTH0_ISSUER', 'AUTH0_AUDIENCE')):
            for part in re.split(r'[,\s]+', v):
                if len(part) >= 6:
                    secrets.append(part)
# Extra literals to redact (e.g. a password typed in chat), comma-separated, never stored in the repo.
secrets += [s.strip() for s in os.environ.get('SCRUB_EXTRA', '').split(',') if len(s.strip()) >= 4]
secrets.sort(key=len, reverse=True)

user = os.environ.get('USERNAME', 'user')
host = os.environ.get('COMPUTERNAME', 'host')
RULES = [
    (re.compile(r'(?i)[a-z]:[\\/]+users[\\/]+[^\\/\s"\']+'), '<HOME>'),
    (re.compile(r'(?i)\b[a-z]:[\\/]+go-beyond-your-stack-starter'), '<GO_REPO>'),
    (re.compile(r'(?i)\b[a-z]:[\\/]+skill-pilot-ai'), '<REPO>'),
    (re.compile(r'(?i)<HOME>[\\/]+appdata[^\s"\'`)]*'), '<APPDATA>'),
    (re.compile(r'(?i)<HOME>[\\/]+\.copilot[^\s"\'`)]*'), '<SESSION_DIR>'),
    (re.compile(r'(?i)\b[a-z]:\\[^\s"\'`)<>|]*'), '<PATH>'),
    (re.compile(r'file:///[^\s)"\']+'), '<FILE_URL>'),
    (re.compile(r'[\w.+-]+@[\w-]+(\.[\w-]+)+'), '<EMAIL>'),
    (re.compile(r'\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b', re.I), '<ID>'),
    (re.compile(r'\b(?:\d{1,3}\.){3}\d{1,3}\b'), '<IP>'),
    (re.compile(r'\bauth0\|[\w-]+'), '<AUTH0_SUBJECT>'),
    (re.compile(r'\b(AIza[0-9A-Za-z_-]{20,}|sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|eyJ[\w-]{10,}\.[\w-]+\.[\w-]+)'), '<SECRET>'),
    (re.compile(r'\b[0-9a-f]{40,64}\b'), '<HASH>'),
    (re.compile(r'(?i)(bearer\s+)[\w.-]{12,}'), r'\1<SECRET>'),
    (re.compile(r'/share/[A-Za-z0-9_-]{43}'), '/share/<TOKEN>'),
    (re.compile(r'req_id=[^\s]+'), 'req_id=<ID>'),
]

def scrub(s):
    if not s:
        return ''
    for v in secrets:
        s = s.replace(v, '<REDACTED>')
    for rx, rep in RULES:
        s = rx.sub(rep, s)
    # A redacted prefix can leave the rest of a key behind (e.g. a key whose prefix is also in .env).
    s = re.sub(r'<REDACTED>[\w-]+', '<REDACTED>', s)
    if len(user) >= 3:
        s = re.sub(re.escape(user), '<USER>', s, flags=re.I)
    if len(host) >= 3:
        s = re.sub(re.escape(host), '<HOST>', s, flags=re.I)
    return s

def short(s, n):
    s = s.strip()
    return s if len(s) <= n else s[:n] + f' … [{len(s) - n} more chars]'

def tool_args(name, args):
    if not isinstance(args, dict):
        return short(str(args), 200)
    if name in ('create',):
        return f"{args.get('path', '')} ({len(args.get('file_text', ''))} chars)"
    if name in ('edit',):
        return f"{args.get('path', '')} (replace {len(args.get('old_str', '') or '')} → {len(args.get('new_str', '') or '')} chars)"
    if name in ('view',):
        r = args.get('view_range')
        return args.get('path', '') + (f' lines {r}' if r else '')
    if name == 'typeInPage' and any(w in json.dumps(args).lower() for w in ('password', 'api key', 'secret', 'token')):
        args = {**args, 'text': '<REDACTED>'}
    if name == 'powershell':
        return short(args.get('command', ''), 400)
    if name in ('grep', 'glob'):
        return short(json.dumps({k: args[k] for k in ('pattern', 'paths', 'glob') if k in args}), 200)
    if name == 'sql':
        return short(args.get('query', ''), 200)
    keep = {k: v for k, v in args.items() if isinstance(v, (str, int, float, bool)) and k not in ('code',)}
    return short(json.dumps(keep, ensure_ascii=False), 240)

out = []
turn_tools = []
def flush_tools():
    global turn_tools
    if turn_tools:
        out.append('<details><summary>' + f'{len(turn_tools)} tool call(s)' + '</summary>\n\n' +
                   '\n'.join(f'- `{n}`: ' + scrub(a).replace('\n', ' ⏎ ').replace('`', "'") for n, a in turn_tools) + '\n\n</details>\n')
        turn_tools = []

counts = {'user': 0, 'assistant': 0, 'tools': 0}
for line in io.open(EVENTS, encoding='utf-8'):
    try:
        e = json.loads(line)
    except ValueError:
        continue
    t, d, ts = e.get('type'), e.get('data') or {}, (e.get('timestamp') or '')[:16].replace('T', ' ')
    if SINCE and (e.get('timestamp') or '') < SINCE:
        continue
    if t == 'user.message':
        flush_tools()
        counts['user'] += 1
        txt = d.get('content') or ''
        atts = d.get('attachments') or []
        names = ', '.join(scrub(a.get('displayName') or a.get('type') or 'attachment') for a in atts if isinstance(a, dict))
        out.append(f'\n---\n\n## 👤 User · {ts}\n\n' + scrub(txt).strip() + (f'\n\n_Attachments: {names}_' if names else '') + '\n')
        for a in atts:
            if not isinstance(a, dict):
                continue
            body = a.get('text')
            path = str(a.get('path') or '')
            if not body and a.get('type') == 'file' and path.lower().endswith('.txt') and os.path.exists(path):
                body = io.open(path, encoding='utf-8', errors='replace').read()
            if body:
                out.append('<details><summary>Attached prompt: ' + scrub(a.get('displayName') or 'text') +
                           '</summary>\n\n````text\n' + scrub(body) + '\n````\n</details>\n')
    elif t == 'assistant.message':
        txt = (d.get('content') or '').strip()
        if txt:
            flush_tools()
            counts['assistant'] += 1
            out.append(f'**🤖 Agent** · {ts}\n\n' + scrub(txt) + '\n')
    elif t == 'tool.execution_start':
        counts['tools'] += 1
        turn_tools.append((d.get('toolName', '?'), tool_args(d.get('toolName', ''), d.get('arguments'))))
    elif t == 'session.model_change':
        flush_tools()
        out.append(f'_Model changed to `{d.get("newModel")}`._\n')
    elif t == 'session.compaction_complete' and d.get('summaryContent'):
        flush_tools()
        out.append('<details><summary>Context compaction summary (written by the agent)</summary>\n\n' + scrub(d['summaryContent']) + '\n\n</details>\n')
flush_tools()

head = ('# Agent session log (scrubbed)\n\n'
        'Exported from the GitHub Copilot agent session (Copilot SDK in VS Code) that built SkillPilot AI. '
        f"{counts['user']} user messages, {counts['assistant']} agent messages, {counts['tools']} tool calls.\n\n"
        'Scrubbing: absolute paths, emails, account and object IDs, IP addresses, secret values, tokens, the local user and '
        'machine names are replaced by `<PLACEHOLDERS>`. Tool *results* and images are omitted (they can echo files or '
        'environment); tool arguments are shortened. Nothing else was edited.\n')
io.open(OUT, 'w', encoding='utf-8', newline='\n').write(head + '\n'.join(out))
print(counts, os.path.getsize(OUT))
