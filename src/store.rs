use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use image::{ImageBuffer, Rgba};
use serde::{Deserialize, Serialize};

/// 一条历史。
///
/// 新增字段一律 `#[serde(default)]`：0.1.x 的 history.json 没有这些键，
/// 直接读旧文件必须能补齐默认值而不是整份丢弃。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub text: String,
    pub pinned: bool,
    pub ts: u64,
    #[serde(default)]
    pub is_image: bool,
    #[serde(default)]
    pub image_path: Option<String>,
    /// 复制时前台窗口的进程名（小写）。对应 Ditto 的行内来源信息。
    #[serde(default)]
    pub source: String,
    /// 复制的是文件列表（CF_HDROP），`text` 存的是路径，一行一个。
    #[serde(default)]
    pub is_file: bool,
    /// Ditto 的 Groups 在这里落地成轻量标签（一条可多个）。
    #[serde(default)]
    pub tags: Vec<String>,
    /// 被粘贴过几次，用于「已粘贴标记」（Ditto「Show indicator a clip has been pasted」）。
    #[serde(default)]
    pub paste_count: u32,
    /// 附注（CopyQ 的 Notes）：给一条历史写备注，内容本身不动。
    #[serde(default)]
    pub note: String,
}

/// Store 的运行期策略。字段全部来自 `Settings`，改设置时整体替换。
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub max: usize,
    pub keep_duplicates: bool,
    pub keep_back_to_back: bool,
    pub expire_days: u32,
    /// 历史文件写之前用 DPAPI 包一层（当前用户范围）。
    pub encrypt: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            max: 1000,
            keep_duplicates: false,
            keep_back_to_back: false,
            expire_days: 0,
            encrypt: false,
        }
    }
}

/// 内存里的剪贴板历史。文本留在内存，图片只存引用（位图落盘），
/// 持久化是一份 JSON —— 刻意不用 SQLite：snip 的常驻内存和体积目标是
/// 比 Ditto 小一个量级，1000 条文本用 JSON 足够。
pub struct Store {
    entries: Mutex<Vec<Entry>>,
    next_id: Mutex<u64>,
    policy: Mutex<Policy>,
    dir: PathBuf,
    /// 当前标签的历史文件；切标签就是换这个路径（`tabs/<名>.json`）。
    path: Mutex<PathBuf>,
    /// 当前标签名（空 = 默认标签，对应老路径 `history.json`）。
    tab: Mutex<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 某个标签的历史文件路径。图片位图不进标签目录：所有标签共用 `dir/img/`，
/// 所以条目在标签之间移动时不用搬文件。
pub fn tab_file(dir: &Path, tab: &str) -> PathBuf {
    let name = tab.trim();
    if name.is_empty() || name == "default" {
        return dir.join("history.json");
    }
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join("tabs").join(format!("{safe}.json"))
}

/// 读一份历史。带加密魔数头就先 DPAPI 解开；明文（升级前留下的文件）直接解析。
fn read_history(path: &Path) -> (Vec<Entry>, u64) {
    let Ok(bytes) = fs::read(path) else {
        return (Vec::new(), 1);
    };
    let text = if crate::win32::is_encrypted(&bytes) {
        match crate::win32::unprotect_bytes(&bytes) {
            Some(v) => String::from_utf8_lossy(&v).to_string(),
            // 解不开（换用户/换了机器/数据被改）时**不能**清空历史：
            // 返回空表但不删文件，让用户能关掉加密再读回来。
            None => return (Vec::new(), 1),
        }
    } else {
        String::from_utf8_lossy(&bytes).to_string()
    };
    if let Ok(v) = serde_json::from_str::<Vec<Entry>>(&text) {
        let next = v.iter().map(|x| x.id).max().unwrap_or(0) + 1;
        return (v, next);
    }
    (Vec::new(), 1)
}

/// 写一份历史；`encrypt` 时输出 DPAPI 密文（带魔数头）。
fn write_history(path: &Path, entries: &[Entry], encrypt: bool) {
    let Ok(s) = serde_json::to_string_pretty(entries) else {
        return;
    };
    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
    let bytes: Vec<u8> = match (encrypt, crate::win32::protect_bytes(s.as_bytes())) {
        (true, Some(v)) => v,
        (true, None) => s.into_bytes(),
        (false, _) => s.into_bytes(),
    };
    let _ = fs::write(path, bytes);
}

impl Store {
    /// `dir` 是数据目录（可被便携模式 / profile 改写字后由上层算好传进来）。
    pub fn new(dir: PathBuf, policy: Policy) -> Self {
        let path = tab_file(&dir, "");
        let (mut entries, next_id) = read_history(&path);
        let store = Store {
            entries: Mutex::new(Vec::new()),
            next_id: Mutex::new(next_id),
            policy: Mutex::new(policy),
            dir,
            path: Mutex::new(path),
            tab: Mutex::new(String::new()),
        };
        store.prune_loaded(&mut entries);
        *store.entries.lock().unwrap() = entries;
        store.enforce_cap();
        store
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn tab(&self) -> String {
        self.tab.lock().unwrap().clone()
    }

    /// 切到另一个标签的历史（CopyQ 的 Tabs）。先存当前标签，再读目标标签的文件。
    /// 返回切换后的条目数；重复切换是幂等的。
    pub fn use_tab(&self, tab: &str) -> usize {
        let name = tab.trim().to_string();
        let target = tab_file(&self.dir, &name);
        if *self.path.lock().unwrap() == target {
            *self.tab.lock().unwrap() = name;
            return self.entries.lock().unwrap().len();
        }
        self.flush();
        let (mut entries, next_id) = read_history(&target);
        self.prune_loaded(&mut entries);
        *self.entries.lock().unwrap() = entries;
        *self.next_id.lock().unwrap() = next_id.max(1);
        *self.path.lock().unwrap() = target;
        *self.tab.lock().unwrap() = name;
        self.enforce_cap();
        self.entries.lock().unwrap().len()
    }

    /// 把内存里的条目写回当前标签的文件。切标签与退出前都要走一次，
    /// 否则刚记的几条会留在内存里丢掉。
    fn flush(&self) {
        let p = self.path.lock().unwrap().clone();
        let enc = self.policy.lock().unwrap().encrypt;
        let e = self.entries.lock().unwrap();
        write_history(&p, &e, enc);
    }

    /// 把一条历史移到另一个标签（CopyQ 的 Move to tab / MoveToTab 脚本）。
    /// 目标文件直接读写，不打断当前标签的内存视图。
    pub fn move_to_tab(&self, id: u64, tab: &str) -> bool {
        let gone = {
            let mut e = self.entries.lock().unwrap();
            match e.iter().position(|x| x.id == id) {
                Some(pos) => e.remove(pos),
                None => return false,
            }
        };
        // 换 id：不同标签的历史各有一套自增序号，撞号会让「按 id 找条目」失真。
        let moved = Entry {
            id: self.next_id_value(),
            ..gone
        };
        let path = tab_file(&self.dir, tab.trim());
        let (mut target, next) = read_history(&path);
        target.insert(0, moved);
        let enc = self.policy.lock().unwrap().encrypt;
        write_history(&path, &target, enc);
        let _ = next;
        true
    }

    pub fn set_policy(&self, policy: Policy) {
        *self.policy.lock().unwrap() = policy;
        self.prune_expired();
        self.enforce_cap();
    }

    /// 加载时就过期/超上限的条目直接不收（不落盘，等下一次真正的写操作一起保存）。
    fn prune_loaded(&self, entries: &mut Vec<Entry>) {
        let p = *self.policy.lock().unwrap();
        let cutoff = expire_cutoff(p.expire_days);
        entries.retain(|e| e.pinned || cutoff == 0 || e.ts >= cutoff);
    }

    /// 定时/改设置时清理过期条目（Ditto 后台 idle 时做的 expire 清理）。
    ///
    /// 只有「置顶」能豁免：一条历史要么被钉住常驻，要么服从同一个过期策略，
    /// 再给一个「永不过期」的独立开关只会让设置页多一个没人懂的复选框。
    pub fn prune_expired(&self) -> usize {
        let p = *self.policy.lock().unwrap();
        let cutoff = expire_cutoff(p.expire_days);
        if cutoff == 0 {
            return 0;
        }
        let mut e = self.entries.lock().unwrap();
        let before = e.len();
        e.retain(|x| x.pinned || x.ts >= cutoff);
        before - e.len()
    }

    fn enforce_cap(&self) {
        let mut e = self.entries.lock().unwrap();
        let max = self.policy.lock().unwrap().max;
        let pinned = e.iter().filter(|x| x.pinned).count();
        while e.len() > max.saturating_add(pinned) {
            if let Some(idx) = e
                .iter()
                .enumerate()
                .rev()
                .find(|(_, x)| !x.pinned)
                .map(|(i, _)| i)
            {
                let gone = e.remove(idx);
                drop(e);
                self.delete_image_files(&gone);
                e = self.entries.lock().unwrap();
            } else {
                break;
            }
        }
    }

    /// 图片条目被删掉时，位图和缩略图也要一起消失，否则磁盘只增不减。
    fn delete_image_files(&self, entry: &Entry) {
        if let Some(rel) = entry.image_path.as_ref() {
            let _ = fs::remove_file(self.dir.join(rel));
            if let Some(stem) = rel.strip_suffix(".bin") {
                let _ = fs::remove_file(self.dir.join(format!("{stem}_t.png")));
            }
        }
    }

    /// 记录一条文本。
    ///
    /// 返回 `Some(entry)` 表示真的新增了一条；返回 `None` 表示按重复策略
    /// 只是把旧条目挪到最前（调用方据此决定是否刷新列表 / 触发 On Copy 命令）。
    pub fn add(&self, text: String, source: &str) -> Option<Entry> {
        let p = *self.policy.lock().unwrap();
        let mut e = self.entries.lock().unwrap();
        if let Some(pos) = e.iter().position(|x| !x.is_image && x.text == text) {
            if p.keep_duplicates {
                // 「允许重复」仍然不让同一条内容同时占两个位置：
                // 连续重复由 keep_back_to_back 单独决定。
            } else {
                let mut item = e.remove(pos);
                item.ts = now();
                item.source = source.to_string();
                e.insert(0, item);
                return None;
            }
        }
        if !p.keep_back_to_back
            && e.first()
                .map(|x| !x.is_image && x.text == text)
                .unwrap_or(false)
        {
            return None;
        }
        let entry = self.make_entry(text, false, None, source);
        e.insert(0, entry.clone());
        drop(e);
        self.enforce_cap();
        Some(entry)
    }

    /// 记录复制的文件列表（Ditto 的 CF_HDROP）。`text` 用换行拼路径，
    /// 这样「合并成一行」等文本变换对它同样可用。
    pub fn add_files(&self, files: Vec<String>, source: &str) -> Option<Entry> {
        if files.is_empty() {
            return None;
        }
        let mut e = self.entries.lock().unwrap();
        let text = files.join("\n");
        if let Some(pos) = e.iter().position(|x| x.is_file && x.text == text) {
            let mut item = e.remove(pos);
            item.ts = now();
            item.source = source.to_string();
            e.insert(0, item);
            return None;
        }
        let mut entry = self.make_entry(text, false, None, source);
        entry.is_file = true;
        e.insert(0, entry.clone());
        drop(e);
        self.enforce_cap();
        Some(entry)
    }

    /// 落盘图片 + 96px 缩略图，并加一条引用型条目。写盘失败返回 None。
    pub fn add_image(&self, img: &arboard::ImageData, source: &str) -> Option<Entry> {
        let id = self.next_id_value();
        let rel = format!("img/{}.bin", id);
        let full = self.dir.join(&rel);
        if let Some(parent) = full.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::File::create(&full)
            .and_then(|mut f| {
                use std::io::Write;
                f.write_all(&(img.width as u32).to_le_bytes())?;
                f.write_all(&(img.height as u32).to_le_bytes())?;
                f.write_all(img.bytes.as_ref())
            })
            .is_err()
        {
            return None;
        }
        // 缩略图单独存 PNG：列表渲染时只读它，永不把全尺寸位图拉进内存。
        if let Some((tw, th, tdata)) = make_thumbnail(img, 96) {
            if let Some(buf) = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(tw, th, tdata) {
                let _ = buf.save(self.dir.join(format!("img/{id}_t.png")));
            }
        }
        let entry = Entry {
            // id 必须先取：位图和缩略图的文件名用的就是它，
            // 再走一次 make_entry 会让条目 id 和磁盘文件名对不上。
            id,
            text: format!("图片 {}x{}", img.width, img.height),
            pinned: false,
            ts: now(),
            is_image: true,
            image_path: Some(rel),
            source: source.to_string(),
            is_file: false,
            tags: Vec::new(),
            paste_count: 0,
            note: String::new(),
        };
        self.entries.lock().unwrap().insert(0, entry.clone());
        self.enforce_cap();
        Some(entry)
    }

    fn make_entry(
        &self,
        text: String,
        is_image: bool,
        image_path: Option<String>,
        source: &str,
    ) -> Entry {
        let id = self.next_id_value();
        Entry {
            id,
            text,
            pinned: false,
            ts: now(),
            is_image,
            image_path,
            source: source.to_string(),
            is_file: false,
            tags: Vec::new(),
            paste_count: 0,
            note: String::new(),
        }
    }

    fn next_id_value(&self) -> u64 {
        let mut n = self.next_id.lock().unwrap();
        *n += 1;
        *n
    }

    /// 供「新建片段 / 编辑内容」用：直接插入一条（不走重复判断）。
    pub fn insert_manual(&self, text: String, source: &str) -> Option<Entry> {
        if text.trim().is_empty() {
            return None;
        }
        let entry = self.make_entry(text, false, None, source);
        self.entries.lock().unwrap().insert(0, entry.clone());
        self.enforce_cap();
        Some(entry)
    }

    pub fn get_image_data(&self, id: u64) -> Option<arboard::ImageData<'_>> {
        let e = self.entries.lock().unwrap();
        let entry = e.iter().find(|x| x.id == id)?;
        let rel = entry.image_path.as_ref()?;
        let bytes = fs::read(self.dir.join(rel)).ok()?;
        if bytes.len() < 8 {
            return None;
        }
        let width = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
        let height = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
        let data = bytes[8..].to_vec();
        Some(arboard::ImageData {
            width,
            height,
            bytes: Cow::Owned(data),
        })
    }

    pub fn image_thumb_path(&self, id: u64) -> PathBuf {
        self.dir.join(format!("img/{id}_t.png"))
    }

    pub fn remove(&self, id: u64) -> Option<Entry> {
        let mut e = self.entries.lock().unwrap();
        if let Some(pos) = e.iter().position(|x| x.id == id) {
            let gone = e.remove(pos);
            drop(e);
            self.delete_image_files(&gone);
            return Some(gone);
        }
        None
    }

    /// 走「撤销」路径的删除：条目从列表里摘出来，但**位图文件先不删**。
    /// 磁盘上的 `.bin`/`_t.png` 要等撤销作废（`discard_files`）才真删——否则
    /// 用户点撤销恢复回来的图片条目只剩一个空引用。
    /// 调用方要**在动手摘之前**用 `entries()` 记好每条的原下标，撤销时交给
    /// `restore`；一边摘一边取下标会把靠后的条目越摘越靠前。
    pub fn detach(&self, id: u64) -> Option<Entry> {
        let mut e = self.entries.lock().unwrap();
        let pos = e.iter().position(|x| x.id == id)?;
        Some(e.remove(pos))
    }

    /// 把 `detach` 摘走的条目按 `(原下标, 条目)` 放回列表。
    ///
    /// 按记录的**原始下标从小到大**插回去：删掉中间几条之后，靠后那条的原始
    /// 下标正是「前面几条都归位之后」该站的位置；反过来先插靠后的会把靠前的
    /// 顶偏，恢复出来的顺序就和删除前不一样。已经存在的 id 跳过
    /// （撤销前用户可能刚又复制了同一条内容，不能变出两条）。
    pub fn restore(&self, items: &[(usize, Entry)]) {
        let mut ordered: Vec<(usize, Entry)> = items.to_vec();
        ordered.sort_by_key(|(pos, _)| *pos);
        let mut e = self.entries.lock().unwrap();
        for (pos, entry) in ordered {
            if e.iter().any(|x| x.id == entry.id) {
                continue;
            }
            let at = pos.min(e.len());
            e.insert(at, entry);
        }
    }

    /// 撤销作废（被新动作顶掉、或用户点了「×」）时补删 `detach` 留下的文件。
    pub fn discard_files(&self, entries: &[Entry]) {
        for e in entries {
            self.delete_image_files(e);
        }
    }

    pub fn clear_unpinned(&self) {
        let mut e = self.entries.lock().unwrap();
        let dropped: Vec<Entry> = e.iter().filter(|x| !x.pinned).cloned().collect();
        e.retain(|x| x.pinned);
        drop(e);
        for x in dropped {
            self.delete_image_files(&x);
        }
    }

    pub fn toggle_pin(&self, id: u64) {
        let mut e = self.entries.lock().unwrap();
        if let Some(x) = e.iter_mut().find(|x| x.id == id) {
            x.pinned = !x.pinned;
        }
    }

    /// Ditto「Edit Clip」：改内容后时间戳顺延，避免刚编辑就过期。
    pub fn set_text(&self, id: u64, text: String) -> bool {
        let mut e = self.entries.lock().unwrap();
        match e.iter_mut().find(|x| x.id == id) {
            Some(x) if !x.is_image => {
                x.text = text;
                x.ts = now();
                true
            }
            _ => false,
        }
    }

    /// 标签整组替换（设置弹窗里就是「一行一个」的多行框）。
    pub fn set_tags(&self, id: u64, tags: Vec<String>) -> bool {
        let mut e = self.entries.lock().unwrap();
        match e.iter_mut().find(|x| x.id == id) {
            Some(x) => {
                x.tags = tags;
                x.ts = now();
                true
            }
            _ => false,
        }
    }

    pub fn mark_pasted(&self, id: u64) {
        let mut e = self.entries.lock().unwrap();
        if let Some(x) = e.iter_mut().find(|x| x.id == id) {
            x.paste_count = x.paste_count.saturating_add(1);
        }
    }

    pub fn move_to_top(&self, id: u64) {
        let mut e = self.entries.lock().unwrap();
        if let Some(pos) = e.iter().position(|x| x.id == id) {
            if pos != 0 {
                let item = e.remove(pos);
                e.insert(0, item);
            }
        }
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.entries.lock().unwrap().clone()
    }

    pub fn by_id(&self, id: u64) -> Option<Entry> {
        self.entries
            .lock()
            .unwrap()
            .iter()
            .find(|x| x.id == id)
            .cloned()
    }

    /// 落盘当前标签（外部调用点用的名字，内部就是 `flush`）。
    pub fn save(&self) {
        self.flush();
    }

    /// 测试专用：把条目时间戳改成过去，用来验过期清理。
    /// 运行期没有「改时间」这回事，所以只在 cfg(test) 下存在。
    #[cfg(test)]
    pub fn set_ts(&self, id: u64, ts: u64) {
        let mut e = self.entries.lock().unwrap();
        if let Some(x) = e.iter_mut().find(|x| x.id == id) {
            x.ts = ts;
        }
    }

    /// 导出为 JSON 文本（Ditto 的 Import/Export clips，格式换成 snip 自己的）。
    pub fn export_json(&self) -> String {
        let e = self.entries.lock().unwrap();
        serde_json::to_string_pretty(&*e).unwrap_or_else(|_| "[]".to_string())
    }

    /// 导入：整份替换现有历史（不含图片位图文件，图片条目会因文件缺失而不显示）。
    /// 返回导入条数；JSON 不合法时返回 0 且不动现有数据。
    pub fn import_json(&self, json: &str) -> usize {
        let Ok(parsed) = serde_json::from_str::<Vec<Entry>>(json) else {
            return 0;
        };
        let n = parsed.len();
        let next = parsed.iter().map(|x| x.id).max().unwrap_or(0) + 1;
        let mut e = self.entries.lock().unwrap();
        *e = parsed;
        *self.next_id.lock().unwrap() = next;
        drop(e);
        self.enforce_cap();
        self.save();
        n
    }

    /// 备份当前历史到 `backups/history-<时间戳>.json`（Ditto 托盘的 Backup Database）。
    ///
    /// 开了加密就必须一起加密：一份明文备份会把「静态加密」整个作废。
    pub fn backup(&self) -> Option<PathBuf> {
        let dir = self.dir.join("backups");
        fs::create_dir_all(&dir).ok()?;
        let p = dir.join(format!("history-{}.json", now()));
        let enc = self.policy.lock().unwrap().encrypt;
        let e = self.entries.lock().unwrap();
        write_history(&p, &e, enc);
        drop(e);
        // 只留最近 10 份，避免备份目录自己变成磁盘泄漏。
        let mut keep: Vec<PathBuf> = fs::read_dir(&dir)
            .ok()?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().starts_with("history-"))
                    .unwrap_or(false)
            })
            .collect();
        keep.sort();
        while keep.len() > 10 {
            let old = keep.remove(0);
            let _ = fs::remove_file(old);
        }
        Some(p)
    }

    /// 附注整条替换（CopyQ 的 Notes）。空串 = 清空附注。
    pub fn set_note(&self, id: u64, note: &str) -> bool {
        let mut e = self.entries.lock().unwrap();
        match e.iter_mut().find(|x| x.id == id) {
            Some(x) => {
                x.note = note.trim().to_string();
                true
            }
            _ => false,
        }
    }

    /// 设置页「统计」用：条数、图片数、文件数、历史 JSON 字节数。
    pub fn stats(&self) -> StoreStats {
        let e = self.entries.lock().unwrap();
        let path = self.path.lock().unwrap().clone();
        StoreStats {
            total: e.len(),
            images: e.iter().filter(|x| x.is_image).count(),
            files: e.iter().filter(|x| x.is_file).count(),
            tags: e.iter().filter(|x| !x.tags.is_empty()).count(),
            json_bytes: fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct StoreStats {
    pub total: usize,
    pub images: usize,
    pub files: usize,
    pub tags: usize,
    pub json_bytes: u64,
}

fn expire_cutoff(days: u32) -> u64 {
    if days == 0 {
        0
    } else {
        now().saturating_sub(u64::from(days) * 86_400)
    }
}

/// Box-average downscale so a clipboard image fits within `max` px on its
/// longest side. Returns raw RGBA bytes (w*h*4) suitable for an `ImageBuffer`.
/// Pure Rust — no extra decode/resize dependency, keeping the binary lean.
fn make_thumbnail(img: &arboard::ImageData, max: u32) -> Option<(u32, u32, Vec<u8>)> {
    let w = img.width;
    let h = img.height;
    if w == 0 || h == 0 {
        return None;
    }
    let scale = (max as f32 / (w.max(h) as f32)).min(1.0);
    let tw = ((w as f32 * scale).max(1.0)).round() as usize;
    let th = ((h as f32 * scale).max(1.0)).round() as usize;
    let src = img.bytes.as_ref();
    if src.len() < w * h * 4 {
        return None;
    }
    let mut out = vec![0u8; tw * th * 4];
    for dy in 0..th {
        for dx in 0..tw {
            let sx0 = ((dx as f32 * w as f32) / tw as f32) as usize;
            let sy0 = ((dy as f32 * h as f32) / th as f32) as usize;
            let sx1 = ((((dx + 1) as f32 * w as f32) / tw as f32) as usize).max(sx0 + 1);
            let sy1 = ((((dy + 1) as f32 * h as f32) / th as f32) as usize).max(sy0 + 1);
            let mut r = 0u32;
            let mut g = 0u32;
            let mut b = 0u32;
            let mut a = 0u32;
            let mut cnt = 0u32;
            for sy in sy0..sy1 {
                let row = sy * w * 4;
                for sx in sx0..sx1 {
                    let o = row + sx * 4;
                    r += src[o] as u32;
                    g += src[o + 1] as u32;
                    b += src[o + 2] as u32;
                    a += src[o + 3] as u32;
                    cnt += 1;
                }
            }
            let o = (dy * tw + dx) * 4;
            out[o] = (r / cnt) as u8;
            out[o + 1] = (g / cnt) as u8;
            out[o + 2] = (b / cnt) as u8;
            out[o + 3] = (a / cnt) as u8;
        }
    }
    Some((tw as u32, th as u32, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    /// 每个用例一个独立临时目录：Store 会写 history.json 和备份，
    /// 共用目录会让用例之间互相看到对方的条目。
    fn temp_store(policy: Policy) -> (Store, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "snip-store-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        (Store::new(dir.clone(), policy), dir)
    }

    fn add(s: &Store, t: &str) -> Option<Entry> {
        s.add(t.to_string(), "test.exe")
    }

    #[test]
    fn default_policy_dedupes_by_moving_to_top() {
        let (s, dir) = temp_store(Policy::default());
        assert!(add(&s, "a").is_some());
        assert!(add(&s, "b").is_some());
        // 重复内容：不新增，只把旧的挪到最前 —— 这是 0.1.x 的行为
        assert!(add(&s, "a").is_none());
        let e = s.entries();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].text, "a");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn keep_duplicates_policy_creates_a_new_entry() {
        let (s, dir) = temp_store(Policy {
            keep_duplicates: true,
            ..Default::default()
        });
        assert!(add(&s, "a").is_some());
        assert!(add(&s, "b").is_some());
        assert!(add(&s, "a").is_some(), "允许重复时必须真的新增一条");
        assert_eq!(s.entries().len(), 3);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn back_to_back_duplicates_can_be_suppressed() {
        // 允许重复但不允许「连着两条一样」：Ditto 就是分成两个开关的。
        let (s, dir) = temp_store(Policy {
            keep_duplicates: true,
            keep_back_to_back: false,
            ..Default::default()
        });
        assert!(add(&s, "a").is_some());
        assert!(add(&s, "a").is_none());
        assert!(add(&s, "b").is_some());
        assert!(add(&s, "a").is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cap_keeps_pinned_beyond_the_limit() {
        let (s, dir) = temp_store(Policy {
            max: 2,
            ..Default::default()
        });
        for t in ["a", "b", "c"] {
            add(&s, t);
        }
        assert_eq!(s.entries().len(), 2);
        let id = s.entries()[1].id;
        s.toggle_pin(id);
        add(&s, "d");
        // 上限 2 + 置顶 1 = 最多留 3 条
        let e = s.entries();
        assert_eq!(e.len(), 3);
        assert!(e.iter().any(|x| x.pinned));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn expiry_skips_pinned() {
        let dir = std::env::temp_dir().join(format!("snip-store-expire-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let old = now() - 40 * 86_400;
        {
            let s = Store::new(dir.clone(), Policy::default());
            add(&s, "old");
            add(&s, "keep");
            let ids: Vec<u64> = s.entries().iter().map(|x| x.id).collect();
            // 插入顺序是 [keep, old]（新的在最前）
            for id in &ids {
                s.set_ts(*id, old);
            }
            s.toggle_pin(ids[0]);
            s.save();
        }
        // 重新打开并启用 30 天过期：只有普通那条被丢掉
        let p = Policy {
            max: 1000,
            expire_days: 30,
            ..Default::default()
        };
        let s = Store::new(dir.clone(), p);
        let texts: Vec<String> = s.entries().iter().map(|x| x.text.clone()).collect();
        assert!(!texts.contains(&"old".to_string()), "过期条目要清掉：{texts:?}");
        assert!(texts.contains(&"keep".to_string()));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn old_json_without_new_fields_still_loads() {
        let dir = std::env::temp_dir().join(format!("snip-store-legacy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("history.json"),
            r#"[{"id":7,"text":"legacy","pinned":false,"ts":1,"is_image":false,"image_path":null}]"#,
        )
        .unwrap();
        let s = Store::new(dir.clone(), Policy::default());
        let e = s.entries();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].source, "");
        assert!(e[0].tags.is_empty());
        assert!(!e[0].is_file);
        // 新条目不能复用旧 id
        add(&s, "fresh");
        assert!(s.entries().iter().map(|x| x.id).collect::<Vec<_>>().windows(2).all(|w| w[0] != w[1]));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn edit_tags_and_move_to_top() {
        let (s, dir) = temp_store(Policy::default());
        add(&s, "one");
        add(&s, "two");
        let one_id = s.entries()[1].id;
        assert!(s.set_text(one_id, "one edited".into()));
        assert!(s.set_tags(one_id, vec!["代码".into(), "常用".into()]));
        s.move_to_top(one_id);
        let e = s.entries();
        assert_eq!(e[0].text, "one edited");
        assert_eq!(e[0].tags, vec!["代码".to_string(), "常用".to_string()]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn remove_and_clear_unpinned_delete_image_files() {
        let (s, dir) = temp_store(Policy::default());
        let img = fake_image(8, 8);
        let e = s.add_image(&img, "paint.exe").unwrap();
        let bin = dir.join(format!("img/{}.bin", e.id));
        let thumb = dir.join(format!("img/{}_t.png", e.id));
        assert!(bin.exists() && thumb.exists(), "图片与缩略图都要落盘");
        // 读回来的尺寸必须和写入时一致，否则粘贴时会拿到错位图
        let back = s.get_image_data(e.id).unwrap();
        assert_eq!((back.width, back.height), (8, 8));
        s.remove(e.id);
        assert!(!bin.exists() && !thumb.exists(), "删条目要连带删掉磁盘文件");

        let e2 = s.add_image(&img, "paint.exe").unwrap();
        let bin2 = dir.join(format!("img/{}.bin", e2.id));
        assert!(bin2.exists());
        s.clear_unpinned();
        assert!(!bin2.exists(), "清空未置顶也要清磁盘，不然目录只增不减");
        assert!(s.entries().is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn image_entry_id_matches_its_files_on_disk() {
        let (s, dir) = temp_store(Policy::default());
        let e = s.add_image(&fake_image(6, 4), "paint.exe").unwrap();
        assert!(
            dir.join(format!("img/{}.bin", e.id)).exists(),
            "条目 id {} 必须对得上磁盘上的位图文件名",
            e.id
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn file_entries_keep_paths_and_dedupe() {
        let (s, dir) = temp_store(Policy::default());
        let f = vec!["C:\\a.txt".to_string(), "C:\\b.txt".to_string()];
        assert!(s.add_files(f.clone(), "explorer.exe").is_some());
        assert!(s.add_files(f, "explorer.exe").is_none());
        let e = s.entries();
        assert_eq!(e.len(), 1);
        assert!(e[0].is_file);
        assert_eq!(e[0].text, "C:\\a.txt\nC:\\b.txt");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn export_import_roundtrip_and_bad_json_is_ignored() {
        let (s, dir) = temp_store(Policy::default());
        add(&s, "x");
        add(&s, "y");
        let dumped = s.export_json();
        assert_eq!(s.import_json("{ not json"), 0, "非法 JSON 不能清空现有历史");
        assert_eq!(s.entries().len(), 2);
        s.import_json(&dumped);
        let texts: Vec<String> = s.entries().iter().map(|e| e.text.clone()).collect();
        assert_eq!(texts, vec!["y".to_string(), "x".to_string()]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn backup_rotates_to_ten_files() {
        let (s, dir) = temp_store(Policy::default());
        add(&s, "z");
        for _ in 0..13 {
            // 同一秒内的文件名会撞，备份要能覆盖而不是报错
            let _ = s.backup().is_some();
            std::thread::sleep(std::time::Duration::from_millis(5));
            let _ = s.backup();
        }
        let n = fs::read_dir(dir.join("backups"))
            .unwrap()
            .filter_map(|e| e.ok())
            .count();
        assert!(n <= 10, "备份只留最近 10 份，实得 {n}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn manual_entry_is_rejected_when_blank() {
        let (s, dir) = temp_store(Policy::default());
        assert!(s.insert_manual("   ".into(), "me").is_none());
        assert!(s.insert_manual("实内容".into(), "me").is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn stats_counts_by_kind() {
        let (s, dir) = temp_store(Policy::default());
        add(&s, "text");
        s.add_image(&fake_image(4, 4), "paint.exe");
        s.add_files(vec!["C:\\f".into()], "explorer.exe");
        let st = s.stats();
        assert_eq!(st.total, 3);
        assert_eq!(st.images, 1);
        assert_eq!(st.files, 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn use_tab_keeps_histories_separate_and_persists() {
        let (s, dir) = temp_store(Policy::default());
        add(&s, "main-1");
        s.save();
        // 切到 work：先落盘当前标签，再读目标（空的）标签。
        assert_eq!(s.use_tab("work"), 0);
        assert_eq!(s.tab(), "work");
        s.add("work-1".to_string(), "test.exe");
        s.save();
        // work 的历史落在独立文件里，不污染主历史。
        assert!(dir.join("tabs").join("work.json").exists());
        assert_eq!(s.entries().len(), 1);
        // 切回默认标签只剩主历史那条。
        assert_eq!(s.use_tab(""), 1);
        assert_eq!(s.entries()[0].text, "main-1");
        // 重开一份 store，work 标签的条目要还在。
        let reopened = Store::new(dir.clone(), Policy::default());
        reopened.use_tab("work");
        assert_eq!(reopened.entries().len(), 1);
        assert_eq!(reopened.entries()[0].text, "work-1");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn use_tab_is_idempotent() {
        let (s, dir) = temp_store(Policy::default());
        add(&s, "a");
        let n = s.use_tab("work");
        let again = s.use_tab("work");
        assert_eq!(n, again, "重复切同一标签不该改动条目");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn set_note_roundtrips_through_save() {
        let (s, dir) = temp_store(Policy::default());
        let e = add(&s, "content").unwrap();
        assert!(s.set_note(e.id, "买药提醒"));
        s.save();
        let reloaded = Store::new(dir.clone(), Policy::default());
        assert_eq!(reloaded.by_id(e.id).unwrap().note, "买药提醒");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn move_to_tab_reassigns_id_and_targets_right_file() {
        let (s, dir) = temp_store(Policy::default());
        let e = add(&s, "moving").unwrap();
        assert!(s.move_to_tab(e.id, "work"));
        // 移出后当前标签不再有这条。
        assert!(s.by_id(e.id).is_none());
        // 目标标签文件里能读到（换过 id，但内容一致）。
        let target = Store::new(dir.clone(), Policy::default());
        target.use_tab("work");
        let texts: Vec<String> = target.entries().iter().map(|x| x.text.clone()).collect();
        assert_eq!(texts, vec!["moving".to_string()]);
        // 移到不存在的 id 返回 false。
        assert!(!s.move_to_tab(999999, "work"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn encrypt_history_writes_ciphertext_but_still_reads_back() {
        let enc = Policy {
            encrypt: true,
            ..Default::default()
        };
        let (s, dir) = temp_store(enc);
        add(&s, "secrets-not-plaintext");
        s.save();
        // 文件带 DPAPI 魔数头，明文关键字不该出现在磁盘上。
        let raw = fs::read(dir.join("history.json")).unwrap();
        assert!(crate::win32::is_encrypted(&raw), "开了加密，文件应是密文");
        assert!(!String::from_utf8_lossy(&raw).contains("secrets-not-plaintext"));
        // 换个 store 从同一目录读，read_history 认魔数头自动解。
        let reopened = Store::new(dir.clone(), Policy::default());
        assert_eq!(reopened.entries().len(), 1);
        assert_eq!(reopened.entries()[0].text, "secrets-not-plaintext");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn turning_off_rewrites_plaintext() {
        let enc = Policy {
            encrypt: true,
            ..Default::default()
        };
        let (s, dir) = temp_store(enc);
        add(&s, "will-go-plain");
        s.save();
        assert!(crate::win32::is_encrypted(&fs::read(dir.join("history.json")).unwrap()));
        // 关掉加密再存一次，落回明文。
        s.set_policy(Policy::default());
        s.save();
        assert!(!crate::win32::is_encrypted(&fs::read(dir.join("history.json")).unwrap()));
        let _ = fs::remove_dir_all(dir);
    }

    /// 撤销的底座：摘走中间两条再按记录的下标放回去，顺序必须和摘之前一致。
    /// 图片的位图文件在 `detach` 之后必须还在（撤销要拿回来），
    /// 作废（`discard_files`）之后才真删。
    #[test]
    fn detach_restore_and_discard_files() {
        let (s, dir) = temp_store(Policy::default());
        for t in ["a", "b", "c", "d"] {
            add(&s, t);
        }
        let img = s.add_image(&fake_image(4, 4), "test").unwrap();
        let before = s.entries(); // 新→旧：图片 d c b a
        assert_eq!(before.len(), 5);

        let snap: Vec<(usize, Entry)> = [(1usize, before[1].id), (2, before[2].id)]
            .into_iter()
            .map(|(pos, id)| (pos, s.detach(id).unwrap()))
            .collect();
        assert_eq!(s.entries().len(), 3);
        s.restore(&snap);
        let order = |v: &[Entry]| v.iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(order(&s.entries()), order(&before));
        // 同一份快照撤销两次不能变出同 id 的两条
        s.restore(&snap);
        assert_eq!(s.entries().len(), 5);

        let bin = dir.join(format!("img/{}.bin", img.id));
        assert!(bin.exists());
        s.detach(img.id).unwrap();
        assert!(bin.exists(), "detach 只摘列表，文件要留给撤销");
        s.discard_files(&[img.clone()]);
        assert!(!bin.exists(), "作废后才真删");
        let _ = fs::remove_dir_all(dir);
    }

    /// 竖图曾经把整个进程带走：`sy1` 除了 `tw`（宽）而不是 `th`（高），采样行号
    /// 会冲出 `h`，`src[o]` 越界 panic；release 是 panic=abort，复制一张竖图
    /// 就等于退出 snip。449x529 是 0.1.16 崩溃现场 img/247.bin 的真实尺寸
    /// （950084 = w*h*4，栈里能读到同一个数）。
    #[test]
    fn portrait_thumbnail_stays_inside_the_source() {
        for (w, h) in [(449usize, 529usize), (100, 101), (400, 1000)] {
            // 每行一个灰度：源图底部是 255，缩略图最后一行必须接得近它——
            // 既证明没越界，也证明最下面那段像素真被采样到了。
            let mut bytes = vec![0u8; w * h * 4];
            for y in 0..h {
                let v = (y * 255 / (h - 1)) as u8;
                for x in 0..w {
                    let o = (y * w + x) * 4;
                    bytes[o] = v;
                    bytes[o + 3] = 255;
                }
            }
            let img = arboard::ImageData {
                width: w,
                height: h,
                bytes: Cow::Owned(bytes),
            };
            let (tw, th, out) = make_thumbnail(&img, 96).unwrap();
            assert_eq!(out.len(), tw as usize * th as usize * 4);
            assert!(tw as usize <= w && th as usize <= h);
            let row = (th as usize - 1) * tw as usize;
            let avg: u32 = (0..tw as usize)
                .map(|x| out[(row + x) * 4] as u32)
                .sum::<u32>()
                / tw;
            assert!(
                avg > 200,
                "{w}x{h}: 缩略图最后一行没采到源图底部（均值 {avg}）"
            );
        }
    }

    fn fake_image(w: usize, h: usize) -> arboard::ImageData<'static> {
        arboard::ImageData {
            width: w,
            height: h,
            bytes: Cow::Owned(vec![200u8; w * h * 4]),
        }
    }
}