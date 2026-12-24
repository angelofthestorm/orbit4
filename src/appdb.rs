use crate::pkg::{Sfo, SfoValue};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};

#[link(name = "winsqlite3", kind = "raw-dylib")]
extern "system" {
    fn sqlite3_open_v2(name: *const c_char, db: *mut *mut c_void, flags: i32, vfs: *const c_char) -> i32;
    fn sqlite3_close(db: *mut c_void) -> i32;
    fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
    fn sqlite3_prepare_v2(db: *mut c_void, sql: *const c_char, n: i32, stmt: *mut *mut c_void, tail: *mut *const c_char) -> i32;
    fn sqlite3_bind_text(stmt: *mut c_void, i: i32, text: *const c_char, n: i32, free: isize) -> i32;
    fn sqlite3_bind_int64(stmt: *mut c_void, i: i32, v: i64) -> i32;
    fn sqlite3_step(stmt: *mut c_void) -> i32;
    fn sqlite3_column_text(stmt: *mut c_void, i: i32) -> *const c_char;
    fn sqlite3_finalize(stmt: *mut c_void) -> i32;
}
const ROW: i32 = 100;
const DONE: i32 = 101;
const TRANSIENT: isize = -1;

pub enum V { T(String), I(i64) }
impl From<&str> for V { fn from(s: &str) -> V { V::T(s.into()) } }
impl From<String> for V { fn from(s: String) -> V { V::T(s) } }
impl From<i64> for V { fn from(i: i64) -> V { V::I(i) } }
impl From<&SfoValue> for V { fn from(v: &SfoValue) -> V { match v { SfoValue::Text(s) => V::T(s.clone()), SfoValue::Int(i) => V::I(*i as i64) } } }

pub struct Db(*mut c_void);
impl Drop for Db { fn drop(&mut self) { unsafe { sqlite3_close(self.0); } } }
impl Db {
    pub fn open(p: &Path) -> Result<Db, String> {
        let name = CString::new(p.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        let mut db = std::ptr::null_mut();
        let r = unsafe { sqlite3_open_v2(name.as_ptr(), &mut db, 0x2 | 0x4, std::ptr::null()) };
        let d = Db(db);
        if r != 0 { return Err(format!("{}: {}", p.display(), d.err())); }
        Ok(d)
    }
    fn err(&self) -> String { unsafe { CStr::from_ptr(sqlite3_errmsg(self.0)).to_string_lossy().into_owned() } }
    pub fn run(&self, sql: &str, args: &[V]) -> Result<Vec<Vec<String>>, String> {
        let q = CString::new(sql).map_err(|e| e.to_string())?;
        let mut st = std::ptr::null_mut();
        if unsafe { sqlite3_prepare_v2(self.0, q.as_ptr(), -1, &mut st, std::ptr::null_mut()) } != 0 { return Err(format!("{sql}: {}", self.err())); }
        let mut keep = vec![];
        for (i, a) in args.iter().enumerate() {
            unsafe {
                match a {
                    V::T(s) => { let c = CString::new(s.as_str()).unwrap_or_default(); sqlite3_bind_text(st, i as i32 + 1, c.as_ptr(), -1, TRANSIENT); keep.push(c); }
                    V::I(v) => { sqlite3_bind_int64(st, i as i32 + 1, *v); }
                }
            }
        }
        let mut rows = vec![];
        loop {
            match unsafe { sqlite3_step(st) } {
                ROW => {
                    let mut r = vec![];
                    for c in 0..8 {
                        let t = unsafe { sqlite3_column_text(st, c) };
                        r.push(if t.is_null() { String::new() } else { unsafe { CStr::from_ptr(t).to_string_lossy().into_owned() } });
                    }
                    rows.push(r);
                }
                DONE => break,
                _ => { let e = self.err(); unsafe { sqlite3_finalize(st); } return Err(format!("{sql}: {e}")); }
            }
        }
        unsafe { sqlite3_finalize(st); }
        Ok(rows)
    }
}

fn size(p: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    rd.flatten().map(|e| match e.file_type() { Ok(t) if t.is_dir() => size(&e.path()), _ => e.metadata().map_or(0, |m| m.len()) }).sum()
}
fn stamp(back: u64) -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()).saturating_sub(back);
    let (days, s) = ((t / 86400) as i64, t % 86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.000", s / 3600, s / 60 % 60, s % 60)
}

pub fn hold(name: &str) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().create(true).write(true).truncate(false).share_mode(0).open(name).ok()
}
pub fn watch(root: PathBuf) {
    let state = move |root: &Path| -> Vec<(String, u64)> {
        let mut l: Vec<_> = std::fs::read_dir(root.join("user/app")).map(|d| d.flatten().filter(|e| e.path().join("sce_sys/param.sfo").exists() && !crate::pkg::incomplete(root, &e.file_name().to_string_lossy()))
            .map(|e| (e.file_name().to_string_lossy().into_owned(), changed(&e.path()))).collect()).unwrap_or_default();
        l.sort();
        l
    };
    let mut known = state(&root);
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        let new = state(&root);
        if new == known || hold("runtime/installing.lock").is_none() { continue; }
        std::thread::sleep(std::time::Duration::from_secs(1));
        if state(&root) != new { continue; }
        if let Err(e) = register(&root, |m| crate::log!("app list: {m}")) { crate::log!("app list: {e}"); continue; }
        let tables = Db::open(&root.join("system/priv/mms/app.db")).and_then(|d| d.run("SELECT name FROM sqlite_master WHERE name GLOB 'tbl_appbrowse_*' AND type='table'", &[]));
        for t in tables.unwrap_or_default() { crate::shell::table_changed(&t[0]); }
        known = new;
    });
}
fn changed(app: &Path) -> u64 {
    std::fs::metadata(app).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}
fn listed(db: &Db, users: &[String], tid: &str, p: &Sfo, app: &Path) -> Result<bool, String> {
    let known = |k: &str| -> Result<Option<String>, String> { Ok(db.run("SELECT val FROM tbl_appinfo WHERE titleId=? AND key=?", &[tid.into(), k.into()])?.first().map(|r| r[0].clone())) };
    if known("#_mtime")? != Some(changed(app).to_string()) || known("APP_VER")? != p.text("APP_VER") { return Ok(false); }
    for t in users { if db.run(&format!("SELECT 1 FROM {t} WHERE titleId=?"), &[tid.into()])?.is_empty() { return Ok(false); } }
    Ok(true)
}
pub fn complete_system(root: &Path, dump: &Path) -> Result<usize, String> {
    let db = Db::open(&root.join("system/priv/mms/app.db"))?;
    db.run("BEGIN", &[])?;
    let mut added = 0;
    for r in db.run("SELECT titleId, val FROM tbl_appinfo WHERE key='_metadata_path' AND val LIKE '/system%' AND titleId NOT IN (SELECT titleId FROM tbl_appinfo WHERE key='ATTRIBUTE')", &[])? {
        let Some(sfo) = std::fs::read(dump.join(r[1].trim_start_matches('/')).join("param.sfo")).ok().and_then(|b| Sfo::parse(&b)) else { continue };
        for (k, v) in &sfo.0 {
            db.run("INSERT INTO tbl_appinfo SELECT ?1,?2,?3 WHERE NOT EXISTS (SELECT 1 FROM tbl_appinfo WHERE titleId=?1 AND key=?2)", &[r[0].as_str().into(), k.as_str().into(), v.into()])?;
        }
        added += 1;
    }
    for k in ["_path_info", "_path_info_2", "_present_box_status"] {
        db.run("INSERT INTO tbl_appinfo SELECT DISTINCT titleId, ?1, 0 FROM tbl_appinfo WHERE titleId NOT IN (SELECT titleId FROM tbl_appinfo WHERE key=?1)", &[k.into()])?;
    }
    db.run("UPDATE tbl_appinfo SET val=CAST(val AS INTEGER) WHERE typeof(val)='text' AND val<>'' AND val NOT GLOB '*[^0-9]*' AND (key GLOB '#*' OR key GLOB '_[a-z]*' \
            OR key GLOB 'USER_DEFINED_PARAM_*' OR key GLOB 'DOWNLOAD_DATA_SIZE*' OR key IN ('ATTRIBUTE','ATTRIBUTE2','ATTRIBUTE_INTERNAL','PARENTAL_LEVEL','APP_TYPE','SYSTEM_VER','REMOTE_PLAY_KEY_ASSIGN','SAVEDATA_MAX_SIZE'))", &[])?;
    db.run("COMMIT", &[])?;
    Ok(added)
}

pub fn register(root: &Path, mut say: impl FnMut(&str)) -> Result<(), String> {
    let mms = root.join("system/priv/mms");
    let db_path = mms.join("app.db");
    if !db_path.exists() { return Err(format!("{} does not exist yet; start the emulator once first", db_path.display())); }
    {
        let ac = Db::open(&mms.join("addcont.db"))?;
        ac.run("CREATE TABLE IF NOT EXISTS addcont (id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, title_id TEXT, dir_name TEXT, content_id TEXT, \
                title TEXT, version TEXT, attribute INTEGER, status INTEGER)", &[])?;
        ac.run("CREATE UNIQUE INDEX IF NOT EXISTS addcont_unique_index on addcont(content_id)", &[])?;
    }
    for f in ["dbr.db-err", "addcont.db-corrupt"] { let _ = std::fs::remove_file(mms.join(f)); }

    let db = Db::open(&db_path)?;
    let users: Vec<String> = db.run("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'tbl_appbrowse_%'", &[])?.into_iter().map(|r| r[0].clone()).collect();
    let mut games: Vec<(String, Sfo, PathBuf)> = vec![];
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root.join("user/app")).map(|r| r.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default();
    dirs.sort();
    for app in dirs {
        let tid = app.file_name().unwrap().to_string_lossy().into_owned();
        if crate::pkg::incomplete(root, &tid) { say(&format!("{tid}: its installation was interrupted, so it is not listed; install it again")); continue; }
        crate::pkg::pictures(root, &tid, false);
        let mut meta = root.join("user/appmeta").join(&tid).join("param.sfo");
        if !meta.exists() { meta = app.join("sce_sys/param.sfo"); }
        let Some(sfo) = std::fs::read(&meta).ok().and_then(|b| Sfo::parse(&b)) else { continue };
        games.push((tid, sfo, app));
    }
    db.run("BEGIN", &[])?;
    for r in db.run("SELECT DISTINCT titleId FROM tbl_appinfo WHERE key='_org_path' AND val LIKE '/user/app/%'", &[])? {
        if !games.iter().any(|g| g.0 == r[0]) {
            db.run("DELETE FROM tbl_appinfo WHERE titleId=?", &[r[0].as_str().into()])?;
            for t in &users { db.run(&format!("DELETE FROM {t} WHERE titleId=?"), &[r[0].as_str().into()])?; }
            say(&format!("{}: not installed, taken off the list", r[0]));
        }
    }
    for (n, (tid, p, app)) in games.iter().enumerate() {
        if listed(&db, &users, tid, p, app)? { continue; }
        let when = stamp(n as u64);
        let bytes = (size(app) + size(&root.join("user/patch").join(tid))) as i64;
        let mtime = changed(app);
        let mut info: Vec<(String, V)> = p.0.iter().map(|(k, v)| (k.clone(), v.into())).collect();
        for (k, v) in [("_metadata_path", V::from(format!("/user/appmeta/{tid}"))), ("_org_path", format!("/user/app/{tid}").into()), ("_contents_location", 0.into()),
                       ("_working_status", 0.into()), ("_view_category", 0.into()), ("#_contents_status", 0.into()), ("#_mtime", (mtime as i64).into()),
                       ("#_size", bytes.into()), ("_external_hdd_app_status", 0.into()), ("_hdd_location", 0.into()),
                       ("_disable_live_detail", 0.into()), ("_present_box_status", 0.into()), ("_path_info", 0.into()), ("_path_info_2", 0.into())] {
            info.push((k.into(), v));
        }
        db.run("DELETE FROM tbl_appinfo WHERE titleId=?", &[tid.as_str().into()])?;
        for (k, v) in info { db.run("INSERT INTO tbl_appinfo VALUES(?,?,?)", &[tid.as_str().into(), k.as_str().into(), v])?; }
        let mut top = 0i64;
        for t in &users {
            if let Some(r) = db.run(&format!("SELECT MAX(lastAccessIndex) FROM {t} WHERE titleId<>?"), &[tid.as_str().into()])?.first() { top = top.max(r[0].parse().unwrap_or(0)); }
        }
        let title = p.text("TITLE").unwrap_or(tid.clone());
        let row: Vec<(&str, V)> = vec![
            ("titleId", tid.as_str().into()), ("contentId", p.text("CONTENT_ID").unwrap_or_default().into()), ("titleName", title.as_str().into()),
            ("metaDataPath", format!("/user/appmeta/{tid}").into()), ("lastAccessTime", when.as_str().into()), ("contentStatus", 0.into()), ("onDisc", 0.into()),
            ("parentalLevel", (p.int("PARENTAL_LEVEL").unwrap_or(1) as i64).into()), ("visible", 1.into()), ("sortPriority", 100.into()), ("pathInfo", 0.into()),
            ("lastAccessIndex", (top + 1).into()), ("dispLocation", 5.into()), ("canRemove", 1.into()), ("category", p.text("CATEGORY").unwrap_or("gd".into()).into()),
            ("contentType", 0.into()), ("pathInfo2", 0.into()), ("presentBoxStatus", 0.into()), ("entitlement", 0.into()), ("contentSize", bytes.into()),
            ("installDate", when.as_str().into()), ("platform", 0.into()), ("uiCategory", "game".into()), ("disableLiveDetail", 0.into()), ("linkType", 0.into()),
            ("folderType", 0.into()), ("positionInFolder", 0.into()), ("hddLocation", 0.into()), ("externalHddAppStatus", 0.into()), ("mTime", when.as_str().into()),
            ("freePsPlusContent", 0.into()), ("entitlementActiveFlag", 0.into()), ("sizeOtherHdd", 0.into()), ("entitlementHidden", 0.into()),
            ("preorderPlaceholderFlag", 0.into()), ("entitlementStatusServiceType", 0.into()), ("creationDate", when.as_str().into()),
        ];
        let cols: Vec<&str> = row.iter().map(|r| r.0).collect();
        let marks = vec!["?"; cols.len()].join(",");
        let vals: Vec<V> = row.into_iter().map(|r| r.1).collect();
        for t in &users {
            db.run(&format!("DELETE FROM {t} WHERE titleId=?"), &[tid.as_str().into()])?;
            let again: Vec<V> = vals.iter().map(|v| match v { V::T(s) => V::T(s.clone()), V::I(i) => V::I(*i) }).collect();
            db.run(&format!("INSERT INTO {t}({}) VALUES({marks})", cols.join(",")), &again)?;
        }
        say(&format!("{tid} {title}: listed on the home screen ({:.2} GB)", bytes as f64 / 1e9));
    }
    db.run("COMMIT", &[])?;
    Ok(())
}
