"""Export unique Chrome and Brave website hosts locally, without copying History."""
import argparse
import ipaddress
import os
from pathlib import Path
import re
import sqlite3
import sys
from contextlib import closing

# Strip everything after the authority inside SQLite. Skip addresses containing
# credentials and IPv6 literals. Never return page URLs to the caller.
HOSTS = """
WITH web AS (
  SELECT substr(url, instr(url, '://') + 3) AS rest FROM urls
  WHERE url LIKE 'https://%' OR url LIKE 'http://%'
), authority AS (
  SELECT substr(rest, 1, min(instr(rest || '/', '/'), instr(rest || '?', '?'),
                            instr(rest || '#', '#')) - 1) AS addr FROM web
)
SELECT DISTINCT lower(substr(addr, 1, instr(addr || ':', ':') - 1))
FROM authority WHERE instr(addr, '@') = 0 AND instr(addr, '[') = 0
"""


def sites(db):
    db.execute("PRAGMA temp_store=MEMORY")
    result = set()
    for (host,) in db.execute(HOSTS):
        host = host.rstrip('.').removeprefix('www.')
        if '.' not in host or host.endswith(('.local', '.localhost', '.internal', '.lan', '.home.arpa')):
            continue
        if not re.fullmatch(r'[a-z0-9.-]{1,253}', host) or '..' in host:
            continue
        try:
            ipaddress.ip_address(host)
        except ValueError:
            result.add(host)
    return result


def scan(path):
    uri = path.as_uri() + '?mode=ro'
    try:
        with closing(sqlite3.connect(uri, uri=True, timeout=0.5)) as db:
            return sites(db), False
    except sqlite3.OperationalError as exc:
        if exc.sqlite_errorcode not in (sqlite3.SQLITE_BUSY, sqlite3.SQLITE_LOCKED):
            raise
    # Best effort for active Chromium profiles. Main database only, no WAL.
    with closing(sqlite3.connect(uri + '&immutable=1', uri=True)) as db:
        return sites(db), True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, default=Path.home() / 'Downloads/skyrise-sites.txt')
    args = parser.parse_args()
    all_sites = set()
    scanned = skipped = locked = 0
    for browser in ('Google/Chrome', 'BraveSoftware/Brave-Browser'):
        root = Path(os.environ['LOCALAPPDATA']) / browser / 'User Data'
        for path in root.glob('*/History'):
            if path.parent.name in ('Guest Profile', 'System Profile'):
                continue
            try:
                found, fallback = scan(path)
            except (sqlite3.Error, OSError) as exc:
                print(f'Skipped {browser} {path.parent.name} ({type(exc).__name__})', file=sys.stderr)
                skipped += 1
                continue
            scanned += 1
            locked += fallback
            all_sites.update(found)
    print(f'{scanned} profiles scanned, {locked} best-effort reads, {skipped} skipped.')
    if not scanned:
        return 1
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(''.join(host + '\n' for host in sorted(all_sites)), encoding='utf-8')
    print(f'{len(all_sites)} unique hosts saved to {args.output}')
    return int(skipped > 0)


if __name__ == '__main__':
    sys.exit(main())
