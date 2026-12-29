"""Export unique Chrome and Brave website hosts locally, without copying History."""
import argparse
import csv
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
  SELECT id, substr(url, instr(url, '://') + 3) AS rest FROM urls
  WHERE url LIKE 'https://%' OR url LIKE 'http://%'
), authority AS (
  SELECT id, substr(rest, 1, min(instr(rest || '/', '/'), instr(rest || '?', '?'),
                            instr(rest || '#', '#')) - 1) AS addr FROM web
), hosts AS (
  SELECT id, lower(substr(addr, 1, instr(addr || ':', ':') - 1)) AS host
  FROM authority WHERE instr(addr, '@') = 0 AND instr(addr, '[') = 0
)
"""

# Chromium stores microseconds since 1601. Use a bit per local calendar day
# so the same day across both browsers and www variants counts only once.
FREQUENCY = HOSTS + """
, recent AS (
  SELECT host, CAST(julianday(date('now','localtime')) -
    julianday(date(visit_time / 1000000 - 11644473600,'unixepoch','localtime')) AS INTEGER) AS age
  FROM visits JOIN hosts ON visits.url = hosts.id
  WHERE visit_time >= (unixepoch('now','localtime','start of day','-29 days','utc')
                       + 11644473600) * 1000000
    AND (transition & 255) NOT IN (3,4,8)
)
SELECT host, sum(DISTINCT (1 << age)), count(*) FROM recent
WHERE age BETWEEN 0 AND 29 GROUP BY host
"""


def sites(db, frequent=False):
    db.execute("PRAGMA temp_store=MEMORY")
    result = {}
    query = FREQUENCY if frequent else HOSTS + 'SELECT DISTINCT host, 0, 0 FROM hosts'
    for host, mask, visits in db.execute(query):
        host = host.rstrip('.').removeprefix('www.')
        if '.' not in host or host.endswith(('.local', '.localhost', '.internal', '.lan', '.home.arpa')):
            continue
        if not re.fullmatch(r'[a-z0-9.-]{1,253}', host) or '..' in host:
            continue
        try:
            ipaddress.ip_address(host)
        except ValueError:
            days, count = result.get(host, (0, 0))
            result[host] = days | mask, count + visits
    return result


def scan(path, frequent=False):
    uri = path.as_uri() + '?mode=ro'
    try:
        with closing(sqlite3.connect(uri, uri=True, timeout=0.5)) as db:
            return sites(db, frequent), False
    except sqlite3.OperationalError as exc:
        if exc.sqlite_errorcode not in (sqlite3.SQLITE_BUSY, sqlite3.SQLITE_LOCKED):
            raise
    # Best effort for active Chromium profiles. Main database only, no WAL.
    with closing(sqlite3.connect(uri + '&immutable=1', uri=True)) as db:
            return sites(db, frequent), True


def rank(chrome, brave, minimum):
    rows = []
    for host in chrome.keys() | brave.keys():
        c, cv = chrome.get(host, (0, 0))
        b, bv = brave.get(host, (0, 0))
        days = (c | b).bit_count()
        if days >= minimum:
            rows.append((host, days, c.bit_count(), b.bit_count(), cv + bv))
    return sorted(rows, key=lambda row: (-row[1], -row[4], row[0]))


def frequent_sites(args):
    base = Path(os.environ['LOCALAPPDATA'])
    chrome, c = scan(base / 'Google/Chrome/User Data' / args.chrome_profile / 'History', True)
    brave, b = scan(base / 'BraveSoftware/Brave-Browser/User Data/Default/History', True)
    rows = rank(chrome, brave, args.min_days)
    output = args.output or Path.home() / 'Downloads/skyrise-frequent-sites.csv'
    output.parent.mkdir(parents=True, exist_ok=True)
    with output.open('w', newline='', encoding='utf-8') as file:
        writer = csv.writer(file)
        writer.writerow(['Host', 'Active days (30d)', 'Chrome days', 'Brave days', 'Visits'])
        writer.writerows(rows)
    print(f'{len(rows)} frequent hosts of {len(chrome.keys() | brave.keys())}, {c+b} best-effort reads.')
    print(f'7+ days: {sum(r[1]>=7 for r in rows)}, 15+ days: {sum(r[1]>=15 for r in rows)}')
    print(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path)
    parser.add_argument('--frequent', action='store_true', help='Rank by distinct days over 30 days')
    parser.add_argument('--chrome-profile', default='Default')
    parser.add_argument('--min-days', type=int, default=3)
    args = parser.parse_args()
    if args.frequent:
        if not re.fullmatch(r'Default|Profile [0-9]+', args.chrome_profile) or not 1 <= args.min_days <= 30:
            parser.error('Expected Default or Profile N, and 1-30 days')
        return frequent_sites(args)
    args.output = args.output or Path.home() / 'Downloads/skyrise-sites.txt'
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
