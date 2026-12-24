import glob, os, re, shutil, sqlite3, struct, sys, time

if len(sys.argv) < 4:
    sys.exit("usage: make_appdb.py <firmware folder> <app.db to create> factory")
dump, out, fresh = sys.argv[1], sys.argv[2], sys.argv[3:] == ["factory"]
users = [*range(0x10000000, 0x10000010), *range(0x20000000, 0x20000004)] if fresh else [int(u, 0) for u in sys.argv[3:]]
core = open(os.path.join(dump, "system/vsh/SceShellCore.elf"), "rb").read()

def text(start):
    i = core.index(start)
    return core[i:core.index(b"\0", i)].decode()

def sfo(path):
    b = open(path, "rb").read()
    keys, data, n = struct.unpack_from("<III", b, 8)
    r = {}
    for i in range(n):
        k, fmt, size, _, d = struct.unpack_from("<HHIII", b, 20 + i * 16)
        key = b[keys + k:b.index(b"\0", keys + k)].decode()
        v = b[data + d:data + d + size]
        r[key] = struct.unpack("<I", v)[0] if fmt == 0x404 else v.rstrip(b"\0").decode("utf8", "replace")
    return r

os.makedirs(os.path.dirname(out), exist_ok=True)
for f in (out, out + "-journal", out + "-corrupt"):
    if os.path.exists(f): os.remove(f)
if not fresh:
    for u in users: os.makedirs(os.path.join(os.path.dirname(out), "../home", f"{u:08x}"), exist_ok=True)
db = sqlite3.connect(out)
db.execute("PRAGMA page_size=4096")
db.execute(text(b"CREATE TABLE IF NOT EXISTS tbl_version("))
db.execute(text(b"CREATE TABLE IF NOT EXISTS tbl_appinfo("))
db.executemany("INSERT INTO tbl_version VALUES(?,?)", [("appver", 75), ("appinfokeyver", 5), ("appinfover", 1), ("appbrowsever", 32),
    ("locale", 1), ("region", 0), ("externalhdd_contentver", 1), ("build_target", 0), ("build_location", 0)])
browse, addon, info = text(b"(titleId TEXT NOT NULL,contentId TEXT,"), text(b"(entitlementId TEXT NOT NULL"), text(b"(key TEXT NOT NULL,value TEXT")
for u in users:
    n = f"{u:010d}"
    db.execute(f"CREATE TABLE tbl_appbrowse_{n} {browse}")
    db.execute(f"CREATE TABLE tbl_addon_{n} {addon}")
    db.execute(f"CREATE TABLE tbl_info_{n} {info}")
GONE = {"CUSA00572", "CUSA00960", "CUSA01780", "CUSA00219", "CUSA00568", "CUSA01000", "CUSA02012", "CUSA01697"}
count = 0
for path in sorted(glob.glob(os.path.join(dump, "system*/**/param.sfo"), recursive=True)):
    m = re.search(r"app[\\/]([A-Z]{4}\d{5})[\\/]", path)
    if not m: continue
    tid, meta = m[1], sfo(path)
    if tid in GONE: continue
    root = "/" + os.path.relpath(os.path.dirname(path), dump).replace("\\", "/")
    row = {**meta, "TITLE": meta.get("TITLE", tid), "CATEGORY": meta.get("CATEGORY", ""), "CONTENT_ID": meta.get("CONTENT_ID", ""), "_metadata_path": root,
           "_path_info": 0, "_path_info_2": 0, "_present_box_status": 0}
    db.executemany("REPLACE INTO tbl_appinfo VALUES(?,?,?)", [(tid, k, v) for k, v in row.items()])
    count += 1
FACTORY = ["NPXS20108", "NPXS20979", "NPXS20110", "NPXS20105", "NPXS20102", "NPXS20104", "NPXS20111"]
now, seen = time.time(), set()
for tid in FACTORY:
    found = glob.glob(os.path.join(dump, f"system*/**/app/{tid}/sce_sys/param.sfo"), recursive=True)
    if not found: continue
    path = found[0]
    m = [None, tid]
    meta = sfo(path)
    title = meta.get("TITLE", "")
    if not title or title in seen or not meta.get("CATEGORY", "").startswith("gd"): continue
    seen.add(title)
    when = time.strftime("%Y-%m-%d %H:%M:%S.000", time.gmtime(now - 60 * len(seen)))
    row = {"titleId": m[1], "contentId": meta.get("CONTENT_ID", ""), "titleName": title, "metaDataPath": "/" + os.path.relpath(os.path.dirname(path), dump).replace("\\", "/"),
        "lastAccessTime": when, "contentStatus": 0, "onDisc": 0, "parentalLevel": 1, "visible": 1, "sortPriority": 100, "pathInfo": 0, "lastAccessIndex": 200 - len(seen), "dispLocation": 5,
        "canRemove": 0, "category": meta["CATEGORY"], "contentType": 0, "pathInfo2": 0, "presentBoxStatus": 0, "entitlement": 0, "contentSize": 0, "installDate": when, "platform": 0,
        "uiCategory": "app", "disableLiveDetail": 0, "linkType": 0, "folderType": 0, "positionInFolder": 0, "hddLocation": 0, "externalHddAppStatus": 0, "mTime": when, "freePsPlusContent": 0,
        "entitlementActiveFlag": 0, "sizeOtherHdd": 0, "entitlementHidden": 0, "preorderPlaceholderFlag": 0, "entitlementStatusServiceType": 0, "creationDate": when}
    for u in users: db.execute(f"INSERT INTO tbl_appbrowse_{u:010d}({','.join(row)}) VALUES({','.join('?' * len(row))})", list(row.values()))
db.commit()
print(f"{out}: {count} system apps, users {users}, {len(seen)} tiles")

priv = os.path.join(os.path.dirname(out), "..")
voice = os.path.join(priv, "nui_data/voice")
os.makedirs(voice, exist_ok=True)
shutil.copyfile(os.path.join(dump, "system_ex/app/NPXS20001/recognition/voice/database/master_voice_gnd_gametitle.db"), os.path.join(voice, "voice_gnd_gametitle.db"))
media = os.path.join(priv, "../common/mms")
os.makedirs(media, exist_ok=True)
if not os.path.exists(os.path.join(media, "av_content.db")):
    shutil.copyfile(os.path.join(dump, "system/common/mms_ro/template_content.db"), os.path.join(media, "av_content.db"))
av = sqlite3.connect(os.path.join(media, "av_content.db"))
for i, u in enumerate([*range(0x10000000, 0x10000010), *range(0x20000000, 0x20000004)]):
    av.execute("INSERT OR IGNORE INTO tbl_Account(account_id, position_of_account) VALUES(?,?)", (u, i + 1))
av.commit(); av.close()
os.makedirs(os.path.join(priv, "cache/profile"), exist_ok=True)
for f in ("mms/dbr.db-err", "nui_data/voice/voice_gnd_gametitle.db-corrupt", "mms/notification.db-corrupt", "../common/mms/av_content.db-corrupt"):
    if os.path.exists(os.path.join(priv, f)): os.remove(os.path.join(priv, f))
