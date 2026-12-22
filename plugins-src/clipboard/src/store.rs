//! SQLite 历史存储：条目 + 原始格式负载 + 收藏分组 + 去重 + 上限淘汰 + 图片落盘维护。

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::clip::CapturedFormats;
use crate::models::{ClipItem, ContentKind, now_ms};

pub const IMAGE_DIR_NAME: &str = "clipboard_images";
const MAX_FORMAT_BYTES: usize = 32 * 1024 * 1024;

pub struct Store {
    conn: Connection,
    pub image_dir: PathBuf,
    pub data_dir: PathBuf,
    /// 打开期间的异常处理记录（如损坏自愈），调用方负责转成日志。
    pub init_notes: Vec<String>,
}

/// 从 CapturedFormats 判定条目主类型与归一化文本（判定口径照上游：image > file > rich > text）。
pub fn classify(cap: &CapturedFormats) -> Option<(ContentKind, String, String)> {
    // 返回 (kind, text, hash_seed)
    if cap.png.is_some() || cap.dib.is_some() {
        let seed = cap
            .png
            .as_deref()
            .map(|b| b.to_vec())
            .or_else(|| cap.dib.clone())
            .unwrap_or_default();
        return Some((ContentKind::Image, String::new(), format!("img:{:x}", crc(&seed))));
    }
    if let Some(files) = &cap.files {
        let json = serde_json::to_string(files).ok()?;
        let hash = format!("files:{:x}", crc(json.as_bytes()));
        return Some((ContentKind::File, json, hash));
    }
    if let Some(text) = &cap.unicode_text {
        let kind = if cap.html.is_some() || cap.rtf.is_some() {
            ContentKind::RichText
        } else {
            ContentKind::Text
        };
        return Some((
            kind,
            text.clone(),
            format!("txt:{:x}", crc(text.as_bytes())),
        ));
    }
    None
}

fn crc(bytes: &[u8]) -> u32 {
    // 快速校验哈希（去重用，非安全用途）
    let mut table = [0u32; 256];
    for (i, item) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *item = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for b in bytes {
        crc = table[((crc ^ u32::from(*b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// 打开数据库并做一次健康体检；返回 Err 时连接已关闭（调用方可安全改名重建）。
fn open_checked(db_path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(db_path)
        .map_err(|e| format!("打开数据库失败: {e}"))?;
    // 先把 WAL 收进主文件再体检：quick_check 只查主文件，不查 WAL 里的帧
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    quick_check_verdict(&conn)?;
    Ok(conn)
}

/// 损坏判定：quick_check 不为 ok（或本身报错）都算损坏。
fn quick_check_verdict(conn: &Connection) -> Result<(), String> {
    match conn.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0)) {
        Ok(s) if s == "ok" => Ok(()),
        Ok(s) => Err(s),
        Err(e) => Err(e.to_string()),
    }
}

/// 把损坏的三件套（db/-wal/-shm）原地改名 `.corrupt-<unix秒>` 隔离，返回时间戳。
/// 不删除：现场留给人工检查；Windows 上打开着的文件不能 rename，调用方须先关闭连接。
fn quarantine_corrupt_db(db_path: &Path) -> String {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        .to_string();
    for suffix in ["", "-wal", "-shm"] {
        let mut name = db_path.as_os_str().to_os_string();
        name.push(suffix);
        let from = PathBuf::from(name);
        if !from.exists() {
            continue;
        }
        let mut to = from.as_os_str().to_os_string();
        to.push(format!(".corrupt-{stamp}"));
        if let Err(err) = std::fs::rename(&from, PathBuf::from(to)) {
            eprintln!("隔离损坏库文件失败 {}: {err}", from.display());
        }
    }
    stamp
}

impl Store {
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        let db_dir = data_dir.join("clipboard");
        std::fs::create_dir_all(&db_dir)
            .map_err(|e| format!("创建数据目录失败: {e}"))?;
        let image_dir = db_dir.join(IMAGE_DIR_NAME);
        std::fs::create_dir_all(&image_dir)
            .map_err(|e| format!("创建图片目录失败: {e}"))?;
        let db_path = db_dir.join("clipboard.db");
        let mut init_notes = Vec::new();
        let conn = match open_checked(&db_path) {
            Ok(conn) => conn,
            Err(verdict) => {
                // 损坏自愈：连接已随 Err 关闭；三件套改名隔离（保留现场不删）后重建。
                // 2026-12-22 实锤：迁移裸拷活库撕裂页后，面板永远报
                // "database disk image is malformed"；与其永久坏死不如隔离重建（丢历史不丢功能）。
                let stamp = quarantine_corrupt_db(&db_path);
                init_notes.push(format!(
                    "历史库损坏（{verdict}），已隔离为 *.corrupt-{stamp} 并重建"
                ));
                open_checked(&db_path)?
            }
        };
        let store = Self {
            conn,
            image_dir,
            data_dir: db_dir,
            init_notes,
        };
        store.create_tables()?;
        Ok(store)
    }

    fn create_tables(&self) -> Result<(), String> {
        self.conn
            .execute_batch(
                r#"
                PRAGMA journal_mode = WAL;
                CREATE TABLE IF NOT EXISTS items (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    kind TEXT NOT NULL,
                    text TEXT NOT NULL DEFAULT '',
                    hash TEXT NOT NULL,
                    image_id TEXT NOT NULL DEFAULT '',
                    image_w INTEGER NOT NULL DEFAULT 0,
                    image_h INTEGER NOT NULL DEFAULT 0,
                    source_app TEXT NOT NULL DEFAULT '',
                    char_count INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    last_used_at INTEGER NOT NULL,
                    favorite INTEGER NOT NULL DEFAULT 0
                );
                CREATE INDEX IF NOT EXISTS idx_items_last_used ON items(last_used_at DESC);
                CREATE INDEX IF NOT EXISTS idx_items_hash ON items(hash);
                CREATE TABLE IF NOT EXISTS raw_formats (
                    item_id INTEGER NOT NULL,
                    format TEXT NOT NULL,
                    data BLOB NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_raw_formats_item ON raw_formats(item_id);
                CREATE TABLE IF NOT EXISTS groups_ (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL UNIQUE,
                    color TEXT NOT NULL DEFAULT '',
                    ord INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE IF NOT EXISTS item_groups (
                    item_id INTEGER PRIMARY KEY,
                    group_id INTEGER NOT NULL
                );
                "#,
            )
            .map_err(|e| format!("建表失败: {e}"))?;
        Ok(())
    }

    /// 存入一条采集结果。重复内容提到最前并更新负载；返回条目 id。
    /// `formats` 为要保存的原始格式负载（kind/name → bytes）。
    pub fn insert(
        &self,
        kind: ContentKind,
        text: &str,
        hash: &str,
        image_id: &str,
        image_w: i64,
        image_h: i64,
        source_app: &str,
        formats: &[(&str, Vec<u8>)],
    ) -> Result<i64, String> {
        let now = now_ms();
        let existing: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT id, image_id FROM items WHERE hash = ?1",
                params![hash],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| format!("查询去重失败: {e}"))?;
        if let Some((id, old_image_id)) = existing {
            let tx = self
                .conn
                .unchecked_transaction()
                .map_err(|e| format!("开启事务失败: {e}"))?;
            tx.execute(
                "UPDATE items SET last_used_at = ?1, kind = ?2, text = ?3, image_id = ?4,
                 image_w = ?5, image_h = ?6, source_app = ?7 WHERE id = ?8",
                params![now, kind.as_str(), text, image_id, image_w, image_h, source_app, id],
            )
            .map_err(|e| format!("刷新重复条目失败: {e}"))?;
            Self::replace_formats_in(&tx, id, formats)?;
            tx.commit().map_err(|e| format!("提交重复条目更新失败: {e}"))?;
            // 重复条目换图：旧图若已无任何条目引用则删除文件
            if old_image_id != image_id {
                self.remove_image_if_unreferenced(&old_image_id);
            }
            return Ok(id);
        }
        let char_count = match kind {
            ContentKind::Text | ContentKind::RichText => text.chars().count() as i64,
            _ => 0,
        };
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("开启事务失败: {e}"))?;
        tx.execute(
            "INSERT INTO items (kind, text, hash, image_id, image_w, image_h, source_app,
             char_count, created_at, last_used_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?9)",
            params![
                kind.as_str(),
                text,
                hash,
                image_id,
                image_w,
                image_h,
                source_app,
                char_count,
                now
            ],
        )
        .map_err(|e| format!("写入条目失败: {e}"))?;
        let id = tx.last_insert_rowid();
        Self::replace_formats_in(&tx, id, formats)?;
        tx.commit().map_err(|e| format!("提交条目失败: {e}"))?;
        Ok(id)
    }

    fn replace_formats_in(
        conn: &Connection,
        id: i64,
        formats: &[(&str, Vec<u8>)],
    ) -> Result<(), String> {
        conn.execute("DELETE FROM raw_formats WHERE item_id = ?1", params![id])
            .map_err(|e| format!("清理旧格式失败: {e}"))?;
        for (name, data) in formats {
            if data.is_empty() || data.len() > MAX_FORMAT_BYTES {
                continue;
            }
            conn.execute(
                "INSERT INTO raw_formats (item_id, format, data) VALUES (?1, ?2, ?3)",
                params![id, name, data],
            )
            .map_err(|e| format!("保存格式负载失败: {e}"))?;
        }
        Ok(())
    }

    /// 图片文件是否仍被任何条目引用（查询失败时保守返回 true，避免误删）。
    fn image_referenced(&self, image_id: &str) -> bool {
        if image_id.is_empty() {
            return false;
        }
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM items WHERE image_id = ?1)",
                params![image_id],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v != 0)
            .unwrap_or(true)
    }

    /// 图片不再被引用时删除落盘文件。
    fn remove_image_if_unreferenced(&self, image_id: &str) {
        if image_id.is_empty() || self.image_referenced(image_id) {
            return;
        }
        let path = self.image_dir.join(format!("{image_id}.png"));
        let _ = std::fs::remove_file(path);
    }

    /// 删除/清空后做一次被动 WAL checkpoint（失败不阻塞业务）。
    fn checkpoint(&self) {
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
    }

    /// 收藏切换（收藏条目被淘汰时快照自己的负载，这里以保留 raw_formats 实现同等效果）。
    pub fn toggle_favorite(&self, id: i64) -> Result<bool, String> {
        self.conn
            .execute(
                "UPDATE items SET favorite = 1 - favorite WHERE id = ?1",
                params![id],
            )
            .map_err(|e| format!("切换收藏失败: {e}"))?;
        let fav: i64 = self
            .conn
            .query_row("SELECT favorite FROM items WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .map_err(|e| format!("读取收藏状态失败: {e}"))?;
        Ok(fav != 0)
    }

    pub fn set_group(&self, id: i64, group_id: Option<i64>) -> Result<(), String> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("开启事务失败: {e}"))?;
        match group_id {
            Some(gid) => {
                // 移入分组视为收藏（分组条目不参与淘汰，与上游口径一致）
                let changed = tx
                    .execute("UPDATE items SET favorite = 1 WHERE id = ?1", params![id])
                    .map_err(|e| format!("移入分组失败: {e}"))?;
                if changed == 0 {
                    return Err("条目不存在".into());
                }
                tx.execute(
                    "INSERT INTO item_groups(item_id, group_id) VALUES (?1, ?2)
                     ON CONFLICT(item_id) DO UPDATE SET group_id = excluded.group_id",
                    params![id, gid],
                )
                .map_err(|e| format!("绑定分组失败: {e}"))?;
            }
            None => {
                // 移出分组：删除分组绑定（不能写 NULL，item_groups.group_id 为 NOT NULL）
                tx.execute("DELETE FROM item_groups WHERE item_id = ?1", params![id])
                    .map_err(|e| format!("解绑分组失败: {e}"))?;
                // 分组附带的收藏状态一并撤销，避免移出后仍被当成收藏保护/展示
                tx.execute(
                    "UPDATE items SET favorite = 0 WHERE id = ?1",
                    params![id],
                )
                .map_err(|e| format!("撤销分组收藏失败: {e}"))?;
            }
        }
        tx.commit().map_err(|e| format!("提交分组变更失败: {e}"))
    }

    pub fn list_groups(&self) -> Result<Vec<(i64, String, String)>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, color FROM groups_ ORDER BY ord, id")
            .map_err(|e| format!("读取分组失败: {e}"))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(|e| format!("读取分组失败: {e}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("读取分组失败: {e}"))?;
        Ok(rows)
    }

    pub fn create_group(&self, name: &str, color: &str) -> Result<i64, String> {
        self.conn
            .execute(
                "INSERT INTO groups_ (name, color) VALUES (?1, ?2)",
                params![name, color],
            )
            .map_err(|e| format!("创建分组失败: {e}"))?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn rename_group(&self, id: i64, name: &str) -> Result<(), String> {
        self.conn
            .execute("UPDATE groups_ SET name = ?2 WHERE id = ?1", params![id, name])
            .map_err(|e| format!("重命名分组失败: {e}"))?;
        Ok(())
    }

    pub fn delete_group(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM groups_ WHERE id = ?1", params![id])
            .map_err(|e| format!("删除分组失败: {e}"))?;
        self.conn
            .execute("DELETE FROM item_groups WHERE group_id = ?1", params![id])
            .map_err(|e| format!("解绑分组失败: {e}"))?;
        Ok(())
    }

    /// 历史列表：视图 = 全部 / 收藏 / 分组；搜索按文本内容；不含图片负载。
    pub fn recent(
        &self,
        limit: i64,
        query: &str,
        favorites_only: bool,
        group_id: Option<i64>,
    ) -> Result<Vec<ClipItem>, String> {
        let mut sql = String::from(
            "SELECT i.id, i.kind, i.text, i.hash, i.image_id, i.image_w, i.image_h,
             i.source_app, i.char_count, i.created_at, i.last_used_at, i.favorite,
             ig.group_id FROM items i LEFT JOIN item_groups ig ON ig.item_id = i.id WHERE 1=1",
        );
        // 空查询传 '%' 通配兜底，两分支共用一个参数
        sql.push_str(" AND i.text LIKE '%' || ?1 || '%'");
        if favorites_only {
            sql.push_str(" AND i.favorite = 1");
        }
        if let Some(g) = group_id {
            sql.push_str(&format!(" AND ig.group_id = {g}"));
        }
        sql.push_str(" ORDER BY i.last_used_at DESC LIMIT ");
        sql.push_str(&limit.max(1).min(1000).to_string());
        let conn = &self.conn;
        let mut stmt = conn.prepare(&sql).map_err(|e| format!("查询历史失败: {e}"))?;
        let map_row = |r: &rusqlite::Row| -> rusqlite::Result<ClipItem> {
            Ok(ClipItem {
                id: r.get(0)?,
                kind: ContentKind::parse(&r.get::<_, String>(1)?),
                text: r.get(2)?,
                hash: r.get(3)?,
                image_id: r.get(4)?,
                image_w: r.get(5)?,
                image_h: r.get(6)?,
                source_app: r.get(7)?,
                char_count: r.get(8)?,
                created_at: r.get(9)?,
                last_used_at: r.get(10)?,
                favorite: r.get::<_, i64>(11)? != 0,
                group_id: r.get(12).ok().flatten(),
            })
        };
        let needle = if query.is_empty() {
            "%".to_string()
        } else {
            query.to_string()
        };
        let rows = stmt
            .query_map(params![needle], map_row)
            .map_err(|e| format!("查询历史失败: {e}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("查询历史失败: {e}"))?;
        Ok(rows)
    }

    pub fn count(&self) -> Result<i64, String> {
        self.conn
            .query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0))
            .map_err(|e| format!("统计失败: {e}"))
    }

    pub fn count_favorites(&self) -> Result<i64, String> {
        self.conn
            .query_row("SELECT COUNT(*) FROM items WHERE favorite = 1", [], |r| r.get(0))
            .map_err(|e| format!("统计失败: {e}"))
    }

    pub fn get_item(&self, id: i64) -> Result<Option<ClipItem>, String> {
        self.conn
            .query_row(
                "SELECT i.id, i.kind, i.text, i.hash, i.image_id, i.image_w, i.image_h,
                 i.source_app, i.char_count, i.created_at, i.last_used_at, i.favorite,
                 ig.group_id FROM items i LEFT JOIN item_groups ig ON ig.item_id = i.id
                 WHERE i.id = ?1",
                params![id],
                |r| {
                    Ok(ClipItem {
                        id: r.get(0)?,
                        kind: ContentKind::parse(&r.get::<_, String>(1)?),
                        text: r.get(2)?,
                        hash: r.get(3)?,
                        image_id: r.get(4)?,
                        image_w: r.get(5)?,
                        image_h: r.get(6)?,
                        source_app: r.get(7)?,
                        char_count: r.get(8)?,
                        created_at: r.get(9)?,
                        last_used_at: r.get(10)?,
                        favorite: r.get::<_, i64>(11)? != 0,
                        group_id: r.get(12).ok().flatten(),
                    })
                },
            )
            .optional()
            .map_err(|e| format!("读取条目失败: {e}"))
    }

    /// 读回一条条目的回放负载。
    pub fn load_formats(&self, id: i64) -> Result<Vec<(String, Vec<u8>)>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT format, data FROM raw_formats WHERE item_id = ?1")
            .map_err(|e| format!("读取负载失败: {e}"))?;
        let rows = stmt
            .query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| format!("读取负载失败: {e}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("读取负载失败: {e}"))?;
        Ok(rows)
    }

    /// 图片条目落盘文件路径。
    pub fn image_path(&self, image_id: &str) -> Option<PathBuf> {
        if image_id.is_empty() {
            return None;
        }
        let p = self.image_dir.join(format!("{image_id}.png"));
        p.is_file().then_some(p)
    }

    /// 删除单条（同一事务连带清理负载与分组绑定，并删除无引用图片文件）。
    pub fn delete(&self, id: i64) -> Result<(), String> {
        let image_id: String = self
            .conn
            .query_row(
                "SELECT image_id FROM items WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("读取条目失败: {e}"))?
            .unwrap_or_default();
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("开启事务失败: {e}"))?;
        tx.execute("DELETE FROM raw_formats WHERE item_id = ?1", params![id])
            .map_err(|e| format!("删除负载失败: {e}"))?;
        tx.execute("DELETE FROM item_groups WHERE item_id = ?1", params![id])
            .map_err(|e| format!("解绑分组失败: {e}"))?;
        tx.execute("DELETE FROM items WHERE id = ?1", params![id])
            .map_err(|e| format!("删除条目失败: {e}"))?;
        tx.commit().map_err(|e| format!("提交删除失败: {e}"))?;
        // 提交后再删文件：保证不会出现「文件已删、数据库仍引用」的中间态
        self.remove_image_if_unreferenced(&image_id);
        self.checkpoint();
        Ok(())
    }

    /// 清空历史（保留收藏），同一事务内清理负载/分组绑定与无引用图片。
    pub fn clear(&self) -> Result<i64, String> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("开启事务失败: {e}"))?;
        let n = tx
            .execute("DELETE FROM items WHERE favorite = 0", [])
            .map_err(|e| format!("清空失败: {e}"))?;
        tx.execute(
            "DELETE FROM raw_formats WHERE item_id NOT IN (SELECT id FROM items)",
            [],
        )
        .map_err(|e| format!("清理负载失败: {e}"))?;
        tx.execute(
            "DELETE FROM item_groups WHERE item_id NOT IN (SELECT id FROM items)",
            [],
        )
        .map_err(|e| format!("清理分组绑定失败: {e}"))?;
        tx.commit().map_err(|e| format!("提交清空失败: {e}"))?;
        let _ = self.purge_unreferenced_images();
        self.checkpoint();
        Ok(n as i64)
    }

    /// 历史上限淘汰：删最旧的非收藏条目，同一事务清理负载/分组绑定并删除无引用图片。
    pub fn limit_history(&self, max_count: i64) -> Result<i64, String> {
        let max_count = max_count.max(0);
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("开启事务失败: {e}"))?;
        let doomed: Vec<i64> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id FROM items WHERE favorite = 0
                     ORDER BY last_used_at DESC, id DESC LIMIT -1 OFFSET ?1",
                )
                .map_err(|e| format!("查询待淘汰条目失败: {e}"))?;
            let rows = stmt
                .query_map(params![max_count], |r| r.get(0))
                .map_err(|e| format!("查询待淘汰条目失败: {e}"))?
                .collect::<Result<Vec<i64>, _>>()
                .map_err(|e| format!("查询待淘汰条目失败: {e}"))?;
            rows
        };
        if doomed.is_empty() {
            tx.commit().map_err(|e| format!("提交失败: {e}"))?;
            return Ok(0);
        }
        for id in &doomed {
            tx.execute("DELETE FROM raw_formats WHERE item_id = ?1", params![id])
                .map_err(|e| format!("清理淘汰负载失败: {e}"))?;
            tx.execute("DELETE FROM item_groups WHERE item_id = ?1", params![id])
                .map_err(|e| format!("清理淘汰分组绑定失败: {e}"))?;
            tx.execute("DELETE FROM items WHERE id = ?1", params![id])
                .map_err(|e| format!("淘汰历史失败: {e}"))?;
        }
        // 兜底清理历史遗留的孤儿负载/绑定
        tx.execute(
            "DELETE FROM raw_formats WHERE item_id NOT IN (SELECT id FROM items)",
            [],
        )
        .map_err(|e| format!("清理孤儿负载失败: {e}"))?;
        tx.execute(
            "DELETE FROM item_groups WHERE item_id NOT IN (SELECT id FROM items)",
            [],
        )
        .map_err(|e| format!("清理孤儿分组绑定失败: {e}"))?;
        tx.commit().map_err(|e| format!("提交淘汰失败: {e}"))?;
        // 数据库已提交后再统一清理无引用图片文件
        let _ = self.purge_unreferenced_images();
        self.checkpoint();
        Ok(doomed.len() as i64)
    }

    /// 粘贴后刷新 last_used_at（配合"粘贴后置顶"口径）。
    pub fn mark_pasted(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE items SET last_used_at = ?2 WHERE id = ?1",
                params![id, now_ms()],
            )
            .map_err(|e| format!("刷新条目失败: {e}"))?;
        Ok(())
    }

    /// 清理无引用图片文件。
    pub fn purge_unreferenced_images(&self) -> Result<usize, String> {
        let ids: std::collections::HashSet<String> = self
            .conn
            .prepare("SELECT image_id FROM items WHERE image_id != ''")
            .map_err(|e| format!("读取图片引用失败: {e}"))?
            .query_map([], |r| r.get(0))
            .map_err(|e| format!("读取图片引用失败: {e}"))?
            .collect::<Result<std::collections::HashSet<_>, _>>()
            .map_err(|e| format!("读取图片引用失败: {e}"))?;
        let mut removed = 0;
        if let Ok(entries) = std::fs::read_dir(&self.image_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.ends_with(".png") {
                    continue;
                }
                let id = name.trim_end_matches(".png").to_string();
                if !ids.contains(&id) {
                    if std::fs::remove_file(entry.path()).is_ok() {
                        removed += 1;
                    }
                }
            }
        }
        Ok(removed)
    }

    /// 数据库收缩（VACUUM）。
    pub fn vacuum(&self) -> Result<(), String> {
        self.conn
            .execute_batch("VACUUM")
            .map_err(|e| format!("收缩数据库失败: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    struct TempStore {
        store: Store,
        root: PathBuf,
    }

    impl TempStore {
        fn new() -> Self {
            let n = NEXT_DIR.fetch_add(1, Ordering::SeqCst);
            let root = std::env::temp_dir().join(format!(
                "zephin-clip-store-test-{}-{}",
                std::process::id(),
                n
            ));
            let _ = std::fs::remove_dir_all(&root);
            let store = Store::open(&root).expect("open store");
            Self { store, root }
        }

        fn write_image(&self, image_id: &str) {
            let path = self.store.image_dir.join(format!("{image_id}.png"));
            std::fs::write(path, b"png").expect("write image");
        }

        fn format_count(&self) -> i64 {
            self.store
                .conn
                .query_row("SELECT COUNT(*) FROM raw_formats", [], |r| r.get(0))
                .expect("count raw_formats")
        }

        fn group_binding_count(&self) -> i64 {
            self.store
                .conn
                .query_row("SELECT COUNT(*) FROM item_groups", [], |r| r.get(0))
                .expect("count item_groups")
        }

        fn image_files(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.store.image_dir)
                .expect("read image dir")
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn limit_history_cleans_formats_bindings_and_images() {
        let t = TempStore::new();
        let mut ids = Vec::new();
        for i in 0..3 {
            let image_id = format!("img{i}");
            t.write_image(&image_id);
            let id = t
                .store
                .insert(
                    ContentKind::Image,
                    "",
                    &format!("img:{i}"),
                    &image_id,
                    1,
                    1,
                    "test.exe",
                    &[("PNG", vec![i as u8; 4])],
                )
                .expect("insert");
            ids.push(id);
        }
        // 模拟历史遗留的孤儿分组绑定（非收藏条目本不应有绑定）
        t.store
            .conn
            .execute(
                "INSERT INTO item_groups(item_id, group_id) VALUES (?1, 999)",
                params![ids[0]],
            )
            .unwrap();
        let removed = t.store.limit_history(1).expect("limit");
        assert_eq!(removed, 2);
        assert_eq!(t.store.count().unwrap(), 1);
        assert_eq!(t.format_count(), 1);
        assert_eq!(t.group_binding_count(), 0);
        assert!(t.store.load_formats(ids[0]).unwrap().is_empty());
        assert!(t.store.load_formats(ids[1]).unwrap().is_empty());
        // 最新条目（i=2）保留，图片目录里只有它引用的图片
        assert_eq!(t.store.load_formats(ids[2]).unwrap().len(), 1);
        assert_eq!(t.image_files(), vec!["img2.png".to_string()]);
    }

    #[test]
    fn duplicate_insert_replaces_image_and_formats() {
        let t = TempStore::new();
        t.write_image("old");
        let id1 = t
            .store
            .insert(
                ContentKind::Image,
                "",
                "img:same",
                "old",
                1,
                1,
                "a.exe",
                &[("PNG", vec![1, 2, 3]), ("HTML Format", vec![9])],
            )
            .unwrap();
        t.write_image("new");
        let id2 = t
            .store
            .insert(
                ContentKind::Image,
                "",
                "img:same",
                "new",
                2,
                2,
                "b.exe",
                &[("PNG", vec![4, 5, 6])],
            )
            .unwrap();
        assert_eq!(id1, id2);
        assert_eq!(t.store.count().unwrap(), 1);
        let fmts = t.store.load_formats(id1).unwrap();
        assert_eq!(fmts.len(), 1);
        assert_eq!(fmts[0].0, "PNG");
        assert_eq!(fmts[0].1, vec![4, 5, 6]);
        assert_eq!(t.format_count(), 1);
        // 旧图片已无引用，应被删除；新图片保留
        assert_eq!(t.image_files(), vec!["new.png".to_string()]);
    }

    #[test]
    fn delete_and_clear_clean_subtables_and_images() {
        let t = TempStore::new();
        let gid = t.store.create_group("g", "").unwrap();
        t.write_image("a");
        let a = t
            .store
            .insert(
                ContentKind::Image,
                "",
                "img:a",
                "a",
                1,
                1,
                "x.exe",
                &[("PNG", vec![1])],
            )
            .unwrap();
        t.store.set_group(a, Some(gid)).unwrap();
        t.store.delete(a).unwrap();
        assert_eq!(t.store.count().unwrap(), 0);
        assert_eq!(t.format_count(), 0);
        assert_eq!(t.group_binding_count(), 0);
        assert!(t.image_files().is_empty());

        // 清空历史：保留收藏，其余负载/图片一起清理
        t.write_image("b");
        let b = t
            .store
            .insert(ContentKind::Image, "", "img:b", "b", 1, 1, "x.exe", &[("PNG", vec![2])])
            .unwrap();
        t.write_image("c");
        let c = t
            .store
            .insert(ContentKind::Image, "", "img:c", "c", 1, 1, "x.exe", &[("PNG", vec![3])])
            .unwrap();
        t.store.toggle_favorite(c).unwrap();
        let removed = t.store.clear().unwrap();
        assert_eq!(removed, 1);
        assert_eq!(t.store.count().unwrap(), 1);
        assert_eq!(t.format_count(), 1);
        assert!(t.store.load_formats(b).unwrap().is_empty());
        assert_eq!(t.store.load_formats(c).unwrap().len(), 1);
        assert_eq!(t.image_files(), vec!["c.png".to_string()]);
    }

    #[test]
    fn set_group_none_deletes_binding_and_clears_favorite() {
        let t = TempStore::new();
        let id = t
            .store
            .insert(ContentKind::Text, "hello", "txt:1", "", 0, 0, "x.exe", &[])
            .unwrap();
        let gid = t.store.create_group("g", "").unwrap();
        t.store.set_group(id, Some(gid)).unwrap();
        let item = t.store.get_item(id).unwrap().unwrap();
        assert_eq!(item.group_id, Some(gid));
        assert!(item.favorite);
        t.store.set_group(id, None).unwrap();
        let item = t.store.get_item(id).unwrap().unwrap();
        assert_eq!(item.group_id, None);
        assert!(!item.favorite);
        assert_eq!(t.group_binding_count(), 0);
        assert!(t.store.set_group(9999, Some(gid)).is_err());
    }
}
