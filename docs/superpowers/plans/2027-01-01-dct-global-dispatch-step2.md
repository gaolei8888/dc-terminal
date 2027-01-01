# Global dispatch, step 2: `dct task "…" -p project`

> **For agentic workers:** use superpowers:subagent-driven-development, one task per implementer, and review after each task. Steps are checkboxes. The code here is a reference that was compiled and run, not an authority: check it against the source and report what does not fit.

**Goal:** the user says what to do and in which project. dct picks a suitable computer in the group, opens a new session there, gives it the task, and says when it goes out, finishes, fails, needs an answer, stops silently, or cannot be reached.

**Architecture:** build on `origin/feat/task-dispatch` (bc59033), which already hands a task to a *named, existing* session through sealed `Kind::Task` messages, with a task book saved on both computers. Three things are added. (1) Each candidate is asked at that moment whether it can take this project (`Request::TaskProbe` over the existing `RemoteCall`); a pure function, `choose`, picks one. (2) A new message, `Wire::Open`, asks the chosen computer to open a session; that computer checks its own switch, saves, and only then opens. (3) The book gains the session's present condition and a list of what the user has been told.

**Tech Stack:** Rust (daemon, TUI, CLI), JSON lines on the local socket, sealed messages over the relay (`crates/dct-mesh`), the TypeScript copy of the protocol in `vscode/`.

**Spec:** `docs/superpowers/specs/2026-12-29-dct-global-dispatch-design.md`. Step 3 (the board column) is out of scope. The branch's own plan, `docs/superpowers/plans/2026-12-30-dct-task-dispatch.md`, arrives with the merge in Task 1.

## Global Constraints

- **Protocol number.** `main` is at 30 (already installed on a computer) and `feat/quota-line` is taking 31. This plan uses **32**. When merging, look at `PROTOCOL_VERSION` on `main` and take the next free number. It lives in `src/proto.rs` (the constant, its doc line and every pinned shape test), `vscode/src/protocol.ts` and `vscode/test/fakeDaemon.ts`; change all three together and run the extension's tests.
- **Keep the branch's rules:** save before saying; recognise a repeat by (computer, id); a session is its number **and** its folder.
- "允许我的其他电脑操作这台" stays off by default and is checked on the computer where the session would open. Nothing here turns it on or goes around it.
- Never start a process, read a slow source or wait for the network while holding the `Mesh` lock.
- Generic code only: no branching on profile names. Differences between agents go in `profiles/*.toml`.
- Anything from another computer is cleaned and bounded before it is stored, shown or typed.
- User-facing text goes through `src/i18n.rs`, in plain Chinese and English.
- Tests use temporary homes. Never touch the real `~/.dct`, never run `dct restart` or install, never contact another computer. Time in tests comes from an injected clock, except in `tests/mesh_e2e.rs`.
- No `cargo fmt`. Commit messages in English, without AI attribution. Do not push.
- Lint: `cargo +1.99.0 clippy --workspace --all-targets --locked -- -D warnings`. Windows: `cargo check --workspace --tests --target x86_64-pc-windows-msvc`.

## Review Focus

1. **Two sessions for one task.** Follow `attempt` through `Auto`, `Wire::Open`, `take_open`, `refuse` and `reseat`, for a lost answer, a late copy and a crash on either side.
2. **The switch.** `may_open` when the request arrives, and `lets_in` again just before opening.
3. **Typing into the wrong screen.** `pick` may type into an opened session only when `Inbox::at_input` is true.
4. **Saying something twice.** Every notice is saved as said before it is said.
5. **Locks.** `open_session`, `at_input`, `offer` and `ask` run outside the `Mesh` lock.

## Decisions, and why

| Question | Decision | Reason in the code |
|---|---|---|
| How a session is created on another computer | `Wire::Open` over the branch's `Kind::Task` channel, not `RemoteCall(Create)` then `Submit` | `RemoteCall` is not remembered by the other side, so a lost answer leaves the caller unable to tell whether a session exists. The task channel saves first and recognises repeats. |
| Reply lost after creation | The originator saves the chosen computer and `attempt` before sending, then repeats only to that computer. The host answers a repeat from its book. A refused or cancelled attempt is remembered, so a late copy opens nothing. | After a host crash the session is found again by the key it carries (`last-sessions.toml`), in `reseat`. |
| "Fill in the seat later", the branch author's suggestion | Yes, with two guards | `tidy` would otherwise close a task whose seat is still 0 as "session closed"; and a crash between opening and saving needs `reseat`. |
| Who types, and when | The host, once, when the input box is visible (`ready_pattern`) | First-run screens (sign-in, folder trust, theme) also look idle. After 60 s without an input box, or at once on a question or an error, the state is 要你回答. When the user clears the screen, the text goes in once. |
| Following the state | The host pushes a `Report` when something changes and repeats it until confirmed. The originator sends one `Ping` per minute to each computer with unfinished tasks. | No polling and no screen requests, so the other computer never shows as being watched: `TaskProbe` and the task messages do not count as presence in `remote_host.rs`. Cost is one small message a minute per busy computer. Three misses in a row means 联系不上. |
| `dct done` on B reaching A | It is saved in B's book and pushed until A confirms | If A is off, nothing is lost. Only the session with the task's number **and** folder can finish it; on A a report counts only if it comes from the computer the task went to. |
| Dispatched sessions cannot dispatch | The daemon checks the calling session's task key, for both forms of `dct task` | The key is saved with the session and restored with it. Limit: the caller is known by `DCT_SESSION_ID`; a session that removes it looks like a plain terminal. This stops accidents, not a hostile program running as the same user. |
| Fresh numbers | `Sampler::fresh(wait)` waits for a reading that began after the question, at most 7 s, on a worker thread | `latest()` returns the old value first. `dct peers` asks twice, 2 s apart, when a reading is old, and labels a reading that is still old with its age. |
| Signed in or not | `login_check` in the profile; exit code 0 is yes, another code is no, anything else is unknown | "No" excludes. "Unknown" does not; if the session then stops at a sign-in screen, the user sees 要你回答. Checked on real claude 2.1.358 (`claude auth status`) and codex 0.180 (`codex login status`). |
| Task file | The branch's `~/.dct/mesh/tasks.json`, with its atomic write, 0600 permissions and limit of 100 finished tasks | Added: a version number. A newer or unreadable file is left untouched and stops only tasks, not all multi-computer features. A damaged file is still moved aside. |
| Old computers | An old dct answers the probe with `RemoteForbidden`, which becomes 那台的 dct 要升级 | Never chosen, and the reason is shown. |
| Once per notice | `Auto.told` and `Book.news` are saved before anything is shown or sent | At most once: a crash in between can lose a notice but never repeats one. The state is still in `dct tasks`. |
| This computer | Does not need the switch, nor the network | The spec's switch is about *other* computers; whoever can run `dct task` here can already open a session here. The computer must still be in a group, because tasks live in the mesh. |

**Queue.** If at least one computer is ruled out only because it is busy, low on memory or restarting, the task waits and is tried again every minute. Otherwise it fails at once with each computer's reason. A task that is already queued does not fail because a computer is briefly offline.

**Race between probe and open.** The host checks again. If the project has become busy, it refuses with that reason; the originator puts the task back in the queue and tries the next computer.

**No second computer.** After a task is handed over it is never given to another computer, even when the first cannot be reached.

## Where the spec and the branch differ

Kept as the branch has them, because the user hardly notices: tasks in `~/.dct/mesh/tasks.json`, not `~/.dct/tasks.json`; reports pushed, not polled; `--timeout` (default 2 h) marks a task overdue; `dct done … --failed`; at most 8000 characters. Both spellings work: `dct tasks` = `dct task list`, `dct task stop` = `dct task cancel`.

For the user to know or decide:

1. Ids are six characters (`#a1b2c3`), not `#12`.
2. `dct task` needs `dct login` even when only this computer is used.
3. `stop` ends the session opened for the task. For a task given to a named session it only tells that session.
4. A silent session is reminded once after 5 idle minutes and reported as 停下了没回报 after about 10.
5. Notices on the board and on Telegram are for tasks dct placed itself, not for tasks given to a named session.
6. A task waiting for an answer keeps its project occupied.
7. Only claude and codex can be placed automatically at first. Others need a `ready_pattern`.
8. Each kind of notice is given once per task, even if a session asks twice. An error on the screen counts as 要你回答.
9. A finished task's session stays open, so that its work can be read.

## Defects found in the branch

The first four were reproduced with tests; Task 1 fixes them.

1. When the book cannot be saved (a full disk), a result, cancel or overdue notice is typed into the session again on every idle tick.
2. A crash between typing a result and saving that fact types it again after restart.
3. An unreadable `tasks.json` makes `Mesh::load` fail, which stops messages and remote control too.
4. A `tasks.json` from a newer dct is treated as damaged and moved aside.
5. (From reading.) A cancel that arrives before its task is forgotten, and the task then runs. Fixed in Task 4.
6. (From reading.) `dct task "修 a/b 的问题"` is taken as an address because of the `/`. Fixed in Task 5.
7. (From reading, left alone.) Text the branch types into sessions is Chinese only.

## How to read the code blocks

`diff` blocks show the change with two lines of context; the text after `@@` names the surrounding item. Apply them by hand. They were generated from a prototype in which every task below was a separate commit. At each of Tasks 1 to 5 the library tests and clippy 1.99.0 passed. At the end the Windows check, the whole workspace test run and the ignored end-to-end tests passed. The extension's tests and type check passed too. Applying the blocks in order to the merged tree reproduces the prototype, apart from the struct literals and the pinned string that the steps describe in words.

---

## Task 1: Merge the branch and fix what it gets wrong

**Files:** `src/daemon.rs`, `src/proto.rs`, `vscode/src/protocol.ts`, `vscode/test/fakeDaemon.ts` (merge); `src/mesh/task.rs`, `src/mesh/store.rs`, `src/mesh/mod.rs`, `src/i18n.rs`, `src/mesh/task/tests.rs`.

**Consumes:** `Store::load_tasks(&self) -> io::Result<(Book, Option<PathBuf>)>`, `Mesh::commit_tasks`, `fn pick(..) -> Vec<Job>`, all from the branch.

**Produces:** `pub(super) const BOOK_VERSION: u32 = 1`; `Book.version: u32`; `Store::tasks_path(&self) -> PathBuf`; `Mesh.tasks_locked: Option<PathBuf>`; `MeshProblem::TasksLocked(String)`.

- [ ] **Step 1: merge.** `git fetch origin && git merge --no-commit origin/feat/task-dispatch`. Two files conflict:
  - `src/daemon.rs`, in `impl Inbox for MeshInbox`: keep both `fn load` (ours) and `fn settling` (theirs).
  - `src/proto.rs`: keep both doc lines, and in `mod tests` take the branch's request string, which holds the four new requests.
- [ ] **Step 2: the number.** Run `git show main:src/proto.rs | grep 'PROTOCOL_VERSION: u32'` and take the next free number (32 here). Set it in `src/proto.rs`:

````rust
/// 30 = 电脑报负载：`PeerView` 多了 `load`。（派活那条分支也用过 30，没发过版。）
///
/// 32 = 派活：多了 `Request::TaskSend` / `TaskList` / `TaskCancel` / `TaskDone`、
/// `Response::TaskSent` / `Task` / `Tasks`，`MeshProblem` 多了 `NoSuchTask` /
/// `TaskNotYours` / `TaskNotStarted` / `TaskClosed` / `TooManyTasks` / `EmptyText`。
pub const PROTOCOL_VERSION: u32 = 32;
````

  Put the same number in every `(PROTOCOL_VERSION, …)` comparison in `mod tests` of that file, in `PROTOCOL_VERSION` in `vscode/src/protocol.ts`, and in the `?? 30` default in `vscode/test/fakeDaemon.ts`. If `feat/quota-line` has merged, keep its doc line and its shapes as well.
- [ ] **Step 3: check the merge alone.** `cargo test --lib`, then in `vscode/` `npm ci && npm test && npm run typecheck`. All pass. Commit: `git commit -m "Merge feat/task-dispatch; protocol 32"`.
- [ ] **Step 4: failing tests.** Change the fixture so that it loads the way `Mesh::load` will, and add three tests:

`src/i18n.rs`

````diff
@@ mod tests {
             Mesh(crate::proto::MeshProblem::TooManyTasks),
             Mesh(crate::proto::MeshProblem::EmptyText),
+            Mesh(crate::proto::MeshProblem::TasksLocked("/p".into())),
             Mesh(crate::proto::MeshProblem::BadInviteCode),
             Mesh(crate::proto::MeshProblem::WrongInviteCode),
````

`src/mesh/task/tests.rs`

````diff
@@ fn boot(
     let signed = roster::sign(r, &ma, &ka);
     let store = Store::at(dir.path().join(who.to_string()));
-    let (book, damaged) = store.load_tasks().unwrap();
+    // 跟 `Mesh::load` 一样：读不了只停派活。
+    let (book, damaged, locked) = match store.load_tasks() {
+        Ok((b, d)) => (b, d, None),
+        Err(_) => (Default::default(), None, Some(store.tasks_path())),
+    };
     let (now, seeds) = (now.clone(), seeds.clone());
     let mut m = Mesh::new(keys(who), "x".into(), Some(signed))
@@ fn boot(
             Sha256::digest(seeds.fetch_add(1, SeqCst).to_le_bytes()).into()
         });
-    (m.tasks, m.tasks_damaged) = (book, damaged);
+    (m.tasks, m.tasks_damaged, m.tasks_locked) = (book, damaged, locked);
     Arc::new(Mutex::new(m))
 }
@@ fn old_finished_tasks_are_dropped_but_unfinished_ones_stay() {
     assert!(all.iter().any(|t| t.id == open.id));
 }
+
+/// 结果只敲一次：存不下的时候一次都不敲，敲完没来得及记就断电也不重敲。
+#[test]
+fn a_result_is_typed_at_most_once() {
+    let mut l = Lab::new();
+    let (t, _) = l.send("B/#7", "x");
+    l.run();
+    l.done(&t.id, "ok").unwrap();
+    sync(&l.b, &l.nb, &mut Pace::default());
+
+    // 存不下：临时文件的位置被一个文件夹占着。
+    let tmp = l.dir.path().join("1").join("tasks.json.tmp");
+    std::fs::create_dir(&tmp).unwrap();
+    for _ in 0..3 {
+        tick(&l.a);
+        l.ia.set_state(1, SessionState::Idle);
+    }
+    assert!(texts(&l.ia).is_empty());
+    std::fs::remove_dir(&tmp).unwrap();
+
+    // 敲的那一刻断电：盘上留下的是敲之前存的那一份。
+    let file = l.dir.path().join("1").join("tasks.json");
+    let at_typing: Arc<Mutex<Vec<u8>>> = Arc::default();
+    let (f, saved) = (file.clone(), at_typing.clone());
+    *l.ia.on_type.lock().unwrap() =
+        Some(Arc::new(move |_, _| *saved.lock().unwrap() = std::fs::read(&f).unwrap()));
+    tick(&l.a);
+    std::fs::write(&file, &*at_typing.lock().unwrap()).unwrap();
+    l.reboot_a();
+    l.ia.set_state(1, SessionState::Idle);
+    tick(&l.a);
+    assert_eq!(texts(&l.ia).len(), 1);
+}
+
+/// 更新的 dct 写的、读不了的：原样留着，只停派活，别的照常。
+#[test]
+fn a_newer_or_unreadable_file_is_left_alone_and_stops_only_tasks() {
+    let mut l = Lab::new();
+    let dir = l.dir.path().join("1");
+    std::fs::create_dir_all(&dir).unwrap();
+    let f = dir.join("tasks.json");
+    let newer = br#"{"version":99,"sent":"?"}"#;
+    std::fs::write(&f, newer).unwrap();
+    l.reboot_a();
+    let r = assign(&l.a, &l.na, "B/#7", "x", 60, None).map(|_| ());
+    assert!(matches!(r, Err(MeshProblem::TasksLocked(_))), "{r:?}");
+    assert_eq!(std::fs::read(&f).unwrap(), newer);
+    std::fs::remove_file(&f).unwrap();
+    std::fs::create_dir(&f).unwrap();
+    assert!(Mesh::load(Store::at(dir)).is_ok(), "留言和远程操作还能用");
+}
+
+/// 分支第一版写的文件里没有新加的那几项，照样读得出来。
+#[test]
+fn a_file_from_before_these_fields_still_loads() {
+    let old = r#"{"sent":[{"id":"a1b2c3","to":"e","session":"s","from":null,"body":"b","created_at":1,"timeout_s":60,"state":"Pending","seq":0,"result":null,"overdue":false,"cancel_owed":false,"tell_result":false,"tell_overdue":false,"tries":0}],"received":[]}"#;
+    let b: Book = serde_json::from_str(old).unwrap();
+    assert_eq!((b.version, b.sent.len()), (0, 1));
+}
````


- [ ] **Step 5: run them.** `cargo test --lib mesh::task` does not compile: no `tasks_path`, `tasks_locked`, `version` or `TasksLocked`.
- [ ] **Step 6: implement.** A notice is marked as said inside `pick`, whose result is used only if `commit_tasks` saved it.

`src/i18n.rs`

````diff
@@ pub mod msg {
                 zh: "这个会话派出去、还没结束的任务已经有 10 件了。等几件做完，或者先取消几件".to_string(),
             ),
+            TasksLocked(p) => t!(
+                lang,
+                en: format!("dct cannot read its task records ({p}). They may have been written by a newer dct. Nothing was done. Update dct and restart it"),
+                zh: format!("任务记录读不了（{p}），可能是更新的 dct 写的。这次什么都没做。请升级 dct，再重启它"),
+            ),
             EmptyText => t!(
                 lang,
````

`src/mesh/mod.rs`

````diff
@@ pub struct Mesh {
     /// 任务记录坏了，被挪到了这里。
     tasks_damaged: Option<std::path::PathBuf>,
+    /// 任务记录读不了（更新的 dct 写的，或者磁盘出错）：派活先停用，别的照常。
+    tasks_locked: Option<std::path::PathBuf>,
     /// 会话从什么时候起一直闲着（unix 秒），催活用。
     idle_since: HashMap<u32, u64>,
@@ impl Mesh {
             tasks: Default::default(),
             tasks_damaged: None,
+            tasks_locked: None,
             idle_since: HashMap::new(),
         }
@@ impl Mesh {
         let name = store.name()?;
         let roster = store.roster()?;
-        let (tasks, damaged) = store.load_tasks()?;
+        // 读不了只停派活这一样：留言、远程操作不该跟着一起没了。
+        let (tasks, damaged, locked) = match store.load_tasks() {
+            Ok((t, d)) => (t, d, None),
+            Err(_) => (Default::default(), None, Some(store.tasks_path())),
+        };
         let mut m = Mesh::new(keys, name, roster);
-        (m.tasks, m.tasks_damaged) = (tasks, damaged);
+        (m.tasks, m.tasks_damaged, m.tasks_locked) = (tasks, damaged, locked);
         m.auto_name = !store.has_chosen_name();
         Ok(m.with_store(store))
````

`src/mesh/store.rs`

````diff
@@ impl Store {
             Err(e) => return Err(e).with_context(|| format!("读不了 {}", path.display())),
         };
+        // 更新的 dct 写的：不是坏了，原样留着，等用户升级。
+        let version = serde_json::from_slice::<serde_json::Value>(&bytes)
+            .ok()
+            .and_then(|v| v.get("version")?.as_u64())
+            .unwrap_or(0);
+        anyhow::ensure!(
+            version <= super::task::BOOK_VERSION.into(),
+            "{} 是更新的 dct 写的",
+            path.display()
+        );
         if let Ok(b) = serde_json::from_slice(&bytes) {
             return Ok((b, None));
@@ impl Store {
     }
 
+    pub fn tasks_path(&self) -> PathBuf {
+        self.dir.join(TASKS)
+    }
+
     pub fn save_tasks(&self, b: &super::task::Book) -> Result<()> {
         self.ensure_dir()?;
````

`src/mesh/task.rs`

````diff
@@ const NOTICE_TRIES: u8 = 3;
 pub(super) const NOTICE_HEAD: &str = "[dct 提醒";
 
+/// 记录的格式。加可以缺的字段不用动它；旧 dct 读不懂的改动才加一。
+pub(super) const BOOK_VERSION: u32 = 1;
+
 #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
 pub struct Book {
+    /// 比 [`BOOK_VERSION`] 大 = 更新的 dct 写的，不碰它（`Store::load_tasks`）。
+    #[serde(default)]
+    pub(super) version: u32,
     #[serde(default)]
     sent: Vec<Sent>,
@@ struct Job {
 enum What {
     Assign { from: String, id: String },
-    Cancel { from: String, id: String },
+    Cancel { id: String },
     Nudge,
     Result { id: String },
@@ impl Mesh {
     /// 改任务记录的唯一一条路：改副本、落盘、再换上。存不下就什么都没改。
     fn commit_tasks<T>(&mut self, f: impl FnOnce(&mut Book) -> T) -> Result<T, MeshProblem> {
+        if let Some(p) = &self.tasks_locked {
+            return Err(MeshProblem::TasksLocked(p.display().to_string()));
+        }
         let mut b = self.tasks.clone();
         let r = f(&mut b);
         if b != self.tasks {
+            b.version = BOOK_VERSION;
             if let Some(s) = &self.store {
                 if let Err(e) = s.save_tasks(&b) {
@@ impl Mesh {
         let (kind, id) = match &j.what {
             What::Assign { id, .. } => ("assign", id.as_str()),
-            What::Cancel { id, .. } => ("cancel", id.as_str()),
+            What::Cancel { id } => ("cancel", id.as_str()),
             What::Nudge => ("nudge", ""),
             What::Result { id } => ("result", id.as_str()),
@@ impl Mesh {
                 }
             }
-            What::Cancel { from, id } => {
-                for r in b
-                    .received
-                    .iter_mut()
-                    .filter(|r| r.id == *id && r.from == *from)
-                {
-                    r.tell_cancel = false;
-                }
-            }
-            What::Nudge => {}
+            // 这几样挑的时候就已经记成说过了。
+            What::Cancel { .. } | What::Nudge | What::Overdue { .. } => {}
             What::Result { id } => {
                 for s in b.sent.iter_mut().filter(|s| s.id == *id) {
@@ impl Mesh {
                 }
             }
-            What::Overdue { id } => {
-                for s in b.sent.iter_mut().filter(|s| s.id == *id) {
-                    s.tell_overdue = false;
-                }
-            }
         });
     }
@@ fn pick(
     now: u64,
 ) -> Vec<Job> {
+    // 每一样都**先记上再敲**（`commit_tasks` 存不下就一件也不敲）：宁可少说
+    // 一次，不说两次。
     let mut jobs = Vec::new();
     let mut free = |seat: &Seat| {
@@ fn pick(
     let head = deliver::MARKER_HEAD;
 
-    for r in b.received.iter().filter(|r| r.tell_cancel) {
+    for r in b.received.iter_mut().filter(|r| r.tell_cancel) {
         if free(&r.seat) {
+            r.tell_cancel = false;
             jobs.push(Job {
                 session: r.seat.id,
@@ fn pick(
                     r.id
                 ),
-                what: What::Cancel {
-                    from: r.from.clone(),
-                    id: r.id.clone(),
-                },
+                what: What::Cancel { id: r.id.clone() },
             });
         }
     }
-    for s in b.sent.iter().filter(|s| s.tell_result) {
+    for s in b.sent.iter_mut().filter(|s| s.tell_result) {
         if s.from.as_ref().is_some_and(&mut free) {
+            s.tell_result = false;
             jobs.push(Job {
                 session: s.from.as_ref().map_or(0, |x| x.id),
@@ fn pick(
         }
     }
-    for s in b.sent.iter().filter(|s| s.tell_overdue) {
+    for s in b.sent.iter_mut().filter(|s| s.tell_overdue) {
         if s.from.as_ref().is_some_and(&mut free) {
+            s.tell_overdue = false;
             jobs.push(Job {
                 session: s.from.as_ref().map_or(0, |x| x.id),
````

`src/proto.rs`

````diff
@@ pub enum MeshProblem {
     /// 已经有结果或者取消了。
     TaskClosed,
+    /// 任务记录读不了（更新的 dct 写的，或者磁盘出错），先不动它。
+    TasksLocked(String),
     /// 这个会话派出去还没结束的活太多了。
     TooManyTasks,
````


- [ ] **Step 7: run.** `cargo test --lib` and the clippy command pass.
- [ ] **Step 8: commit.** `git commit -am "fix(mesh): say each task notice once, and keep a task file dct cannot read"`

## Task 2: Know the truth about a computer, and choose

**Files:** create `src/mesh/task/choose.rs`. Change `src/sys/load.rs`, `src/profile.rs`, `profiles/claude.toml`, `profiles/codex.toml`, `src/daemon.rs`, `src/mesh/{mod,deliver,cli,task}.rs`, `src/proto.rs`, `src/i18n.rs`, `vscode/src/protocol.ts`.

**Consumes:** `sys::load::{Sampler, MachineLoad, read_machine}` and `PeerLoad` from step 1.

**Produces:**

````rust
// src/sys/load.rs
impl<T: Clone + Send + 'static> Sampler<T> {
    pub fn latest(&self) -> Option<(T, Duration)>;      // value and its age; was Option<T>
    pub fn fresh(&self, wait: Duration) -> Option<T>;   // a reading that began after this call
}
pub fn exit_ok(argv: &[String], timeout: Duration) -> Option<bool>;
// src/profile.rs
impl Profile {
    pub fn ready_regex(&self) -> Result<Option<regex::Regex>>;
    pub fn signed_in(&self, run: &dyn Fn(&[String]) -> Option<bool>) -> Option<bool>;
}
// src/mesh/task/choose.rs
pub fn choose(candidates: &[Candidate], need: &Need, default_agent: &str) -> Choice;
// src/mesh/deliver.rs
pub const REASK_AFTER: Duration;
// src/proto.rs: PeerLoad.age_s: Option<u32>
````

- [ ] **Step 1: failing tests.** Besides the tests at the end of `choose.rs` in Step 3, one for every exclusion and every level of the ranking:

`src/daemon.rs`

````diff
@@ mod tests {
             load: crate::sys::load::Sampler::new(
                 Arc::new(std::time::Instant::now),
-                Arc::new(|| (Default::default(), vec!["claude".into()])),
+                Arc::new(|| Reading {
+                    machine: Default::default(),
+                    agents: vec![
+                        crate::mesh::task::choose::AgentOffer {
+                            name: "claude".into(),
+                            signed_in: None,
+                        },
+                        crate::mesh::task::choose::AgentOffer {
+                            name: "codex".into(),
+                            signed_in: Some(false),
+                        },
+                    ],
+                }),
             ),
         };
````

`src/mesh/cli.rs`

````diff
@@ mod tests {
             load: load.map(|machine| PeerLoad {
                 machine,
+                age_s: Some(if name == "win" { 7200 } else { 3 }),
                 ..Default::default()
             }),
@@ mod tests {
                 "  本机  (这台)\n    负载还没读到\n{n}\
                  \x20 gb10  (在线)\n    20 核 · 内存空闲 68% · 负载 3% · NVIDIA GB10 0%\n{n}\
-                 \x20 win  (在线)\n    1 核 · RTX\n{n}\
+                 \x20 win  (在线)\n    1 核 · RTX（120 分钟前的）\n{n}\
                  \x20 blank  (在线)\n    负载不知道\n{n}\
                  \x20 old  (在线)\n    负载不知道（那台的 dct 要升级）\n{n}\
@@ mod tests {
             "    load not read yet\n",
             "    20 cores · 68% memory free · load 3% · NVIDIA GB10 0%\n",
-            "    1 core · RTX\n",
+            "    1 core · RTX (120 min ago)\n",
             "    load unknown\n",
             "    load unknown (that computer's dct needs an update)\n",
````

`src/mesh/deliver.rs`

````diff
@@ mod tests {
     }
 
+    /// 头一轮报的是一小时前的数：隔一下再问，第二轮的新数才算。
+    #[test]
+    fn an_old_reading_is_asked_for_again() {
+        let inbox = FakeInbox::new();
+        let aged = |free, age| PeerLoad {
+            machine: MachineLoad { mem_free_percent: Some(free), ..Default::default() },
+            age_s: Some(age),
+            ..Default::default()
+        };
+        *inbox.load.lock().unwrap() = Some(aged(90, 3600));
+        let ka = keys(1);
+        let mut m = Mesh::new(ka, "A".into(), None);
+        m.ensure_group().unwrap();
+        m.inbox = Some(inbox.clone());
+        let m = Mutex::new(m);
+        /// 第一轮问完之后，后台读到了新的。
+        struct Later(Arc<FakeInbox>, PeerLoad, std::sync::atomic::AtomicUsize);
+        impl Net for Later {
+            fn peers(&self) -> Result<Vec<String>, LinkError> {
+                if self.2.fetch_add(1, Ordering::SeqCst) == 1 {
+                    *self.0.load.lock().unwrap() = Some(self.1.clone());
+                }
+                Ok(vec![])
+            }
+            fn send(&self, _: &str, _: Vec<u8>) -> Result<(), LinkError> {
+                Ok(())
+            }
+            fn ask(&self, _: &str, _: Vec<u8>, _: Duration) -> Result<Vec<u8>, LinkError> {
+                Err(LinkError::Unreachable)
+            }
+            fn reply(&self, _: &str, _: u64, _: Vec<u8>) -> Result<(), LinkError> {
+                Ok(())
+            }
+        }
+        let net = Later(inbox, aged(20, 1), Default::default());
+        let free = |v: Vec<PeerView>| v[0].load.as_ref().unwrap().machine.mem_free_percent;
+        assert_eq!(free(peers_twice(&m, &net, Duration::ZERO).unwrap()), Some(20));
+        // 读数新的就只问一轮。
+        peers_twice(&m, &net, Duration::ZERO).unwrap();
+        assert_eq!(net.2.load(Ordering::SeqCst), 3);
+    }
+
     fn busy_load() -> PeerLoad {
         PeerLoad {
@@ mod tests {
             projects: vec!["/w/dc-terminal".into()],
             agents: vec!["claude".into()],
+            age_s: Some(3),
         }
     }
````

`src/profile.rs`

````diff
@@ mod tests {
     }
 
+    /// 实拍的画面：codex 0.180、claude 2.1.358（2027-01-01）。
+    #[test]
+    fn first_run_screens_are_asking_and_only_the_input_box_is_ready() {
+        let hit = |p: &Profile, s: &str| {
+            (
+                p.ask_regex().unwrap().unwrap().is_match(s),
+                p.ready_regex().unwrap().unwrap().is_match(s),
+            )
+        };
+        let codex = Profile::builtin("codex").unwrap();
+        let login = "  Choose how you want to use Codex.\n> 1. Sign in with ChatGPT\n  Press enter to continue\n\n";
+        let trust = "  Trust this folder? Codex can read, edit, and run files here\n\n› 1. Trust and continue\n  2. Back to Agent Command Center\n\n  enter continue · esc back · ⌃c quit\n";
+        let ready = "─────\n› Ask Codex to do anything\n─────\n  GPT-6.3 Astra default · /w/p\n  ← for agents · ? for shortcuts\n";
+        assert_eq!(hit(&codex, login), (true, false));
+        assert_eq!(hit(&codex, trust), (true, false));
+        assert_eq!(hit(&codex, ready), (false, true));
+        // 回答里引用了这句话，后面还有别的：不算弹框。
+        assert!(!hit(&codex, &format!("  Press enter to continue\n{ready}")).0);
+
+        let claude = Profile::builtin("claude").unwrap();
+        let login = " Select login method:\n\n ❯ 1. Claude account with subscription · Individual, Team, or Enterprise\n\n   2. Anthropic Console account · API usage billing\n";
+        assert!(!hit(&claude, login).1);
+        assert!(hit(&claude, "❯ \n  ⏵⏵ bypass permissions on (shift+tab to cycle)\n").1);
+    }
+
+    #[test]
+    fn signed_in_asks_the_command_or_says_it_does_not_know() {
+        let asked = std::cell::RefCell::new(Vec::new());
+        let run = |c: &[String]| {
+            asked.borrow_mut().push(c.join(" "));
+            Some(false)
+        };
+        assert_eq!(Profile::builtin("claude").unwrap().signed_in(&run), Some(false));
+        assert_eq!(Profile::builtin("codex").unwrap().signed_in(&run), Some(false));
+        assert_eq!(Profile::builtin("opencode").unwrap().signed_in(&run), None);
+        assert_eq!(*asked.borrow(), ["claude auth status", "codex login status"]);
+    }
+
     #[test]
     fn bad_ask_pattern_is_an_error() {
````

`src/proto.rs`

````diff
@@ mod tests {
                 projects: vec!["/d".into()],
                 agents: vec!["claude".into()],
+                age_s: Some(4),
             }),
         }]))
@@ mod tests {
                 r#"{"MeshSent":"Delivered"}"#,
                 r##"{"MeshSent":{"NoSuchSession":["#3 a（b）"]}}"##,
-                r#"{"MeshPeers":[{"name":"A","online":true,"os":"macos","sessions":[{"name":"s","state":"闲","dir":"/d"}],"tentacles":["cam"],"load":{"machine":{"arch":"aarch64","cores":20,"mem_total_mb":100,"mem_free_percent":68,"load_percent":null,"gpu":{"name":"g","busy_percent":null}},"projects":["/d"],"agents":["claude"]}}]}"#
+                r#"{"MeshPeers":[{"name":"A","online":true,"os":"macos","sessions":[{"name":"s","state":"闲","dir":"/d"}],"tentacles":["cam"],"load":{"machine":{"arch":"aarch64","cores":20,"mem_total_mb":100,"mem_free_percent":68,"load_percent":null,"gpu":{"name":"g","busy_percent":null}},"projects":["/d"],"agents":["claude"],"age_s":4}}]}"#
             ),
             "协议的线上形状变了。把 PROTOCOL_VERSION 加一，再把这里的期望值更新成新的形状。"
````

`src/sys/load.rs`

````diff
@@ impl<T: Clone + Send + 'static> Sampler<T> {
 mod tests {
     use super::*;
+
+    #[test]
+    fn fresh_waits_for_a_new_reading_and_never_settles_for_an_old_one() {
+        let base = Instant::now();
+        let secs = Arc::new(std::sync::atomic::AtomicU64::new(0));
+        let n = Arc::new(AtomicU32::new(0));
+        let (c, r) = (secs.clone(), n.clone());
+        let s = Sampler::new(
+            Arc::new(move || base + Duration::from_secs(c.load(Ordering::SeqCst))),
+            Arc::new(move || r.fetch_add(1, Ordering::SeqCst) + 1),
+        );
+        assert_eq!(s.fresh(Duration::from_secs(5)), Some(1));
+        secs.store(3600, Ordering::SeqCst);
+        assert_eq!(s.latest(), Some((1, Duration::from_secs(3600))), "旧的带着岁数");
+        assert_eq!(s.fresh(Duration::from_secs(5)), Some(2));
+
+        let stuck: Sampler<u32> = Sampler::new(
+            Arc::new(Instant::now),
+            Arc::new(|| {
+                std::thread::sleep(Duration::from_secs(2));
+                1
+            }),
+        );
+        assert_eq!(stuck.fresh(Duration::from_millis(50)), None);
+    }
+
+    #[test]
+    #[cfg(unix)]
+    fn exit_ok_reads_the_exit_code_and_gives_up_on_a_hang() {
+        let sh = |s: &str| vec!["sh".to_string(), "-c".into(), s.into()];
+        let t = Duration::from_secs(5);
+        assert_eq!(exit_ok(&sh("exit 0"), t), Some(true));
+        assert_eq!(exit_ok(&sh("exit 1"), t), Some(false));
+        assert_eq!(exit_ok(&["no-such-command-xyz".into()], t), None);
+        assert_eq!(exit_ok(&sh("sleep 5"), Duration::from_millis(50)), None);
+    }
+
     use std::sync::atomic::{AtomicU32, Ordering};
     use std::sync::mpsc;
@@ mod tests {
         );
         // 读的那一下卡着：调用方拿到「还没有」就走。
-        assert_eq!(s.latest(), None);
-        assert_eq!(s.latest(), None);
+        assert_eq!(s.latest().map(|(v, _)| v), None);
+        assert_eq!(s.latest().map(|(v, _)| v), None);
         go.send(()).unwrap();
         s.wait();
@@ mod tests {
 
         // 不到 10 秒：给缓存，不重读。
-        assert_eq!(s.latest(), Some(1));
+        assert_eq!(s.latest().map(|(v, _)| v), Some(1));
         s.wait();
         assert_eq!(reads.load(Ordering::SeqCst), 1);
@@ mod tests {
         // 旧了：先回旧值，后台读一次。
         *now.lock().unwrap() += STALE_AFTER + Duration::from_secs(1);
-        assert_eq!(s.latest(), Some(1));
-        assert_eq!(s.latest(), Some(1));
+        assert_eq!(s.latest().map(|(v, _)| v), Some(1));
+        assert_eq!(s.latest().map(|(v, _)| v), Some(1));
         go.send(()).unwrap();
         s.wait();
-        assert_eq!(s.latest(), Some(2));
+        assert_eq!(s.latest().map(|(v, _)| v), Some(2));
         assert_eq!(reads.load(Ordering::SeqCst), 2);
     }
@@ mod tests {
             }),
         );
-        assert_eq!(s.latest(), None);
+        assert_eq!(s.latest().map(|(v, _)| v), None);
         s.wait();
-        assert_eq!(s.latest(), None);
+        assert_eq!(s.latest().map(|(v, _)| v), None);
         s.wait();
-        assert_eq!(s.latest(), Some(1));
+        assert_eq!(s.latest().map(|(v, _)| v), Some(1));
     }
 }
````


- [ ] **Step 2: run.** `cargo test --lib` does not compile: `fresh`, `age_s`, `signed_in` and the new profile fields are missing.
- [ ] **Step 3: implement.** `ready_pattern` describes something that is on the screen only when the agent accepts input. `Reading` replaces the sampler's tuple. The new `Profile` fields make every `Profile { … }` literal need `ready_pattern: None, login_check: vec![],`; the compiler lists them (`src/bridge.rs`, `src/daemon.rs`, `src/session.rs`, `src/ui/mod.rs`, and `tests/{concurrency,grid_reply,profiles_flow,slow_input}.rs`).

`profiles/claude.toml`

````diff
@@ error_pattern = "API Error|Connection closed mid-response"
 # 和底栏，不能把会话判成「等你回答」。
 ask_pattern = '(?m)^\s*(?:Enter to confirm · Esc to cancel|Enter to select · (?:↑/↓ to navigate · )?Esc to (?:cancel|go back)|↑/↓ to navigate · enter to continue(?: · ctrl\+t to (?:disable|enable) highlighting)?)\s*\z'
+# 派来的任务等看见它才送进去。输入框下面那一行，启动完才画。登录、信任、选颜色几个画面上都没有（2026-12，2.1.358）。
+ready_pattern = "bypass permissions on"
+login_check = ["claude", "auth", "status"]
 # 看板 activity 那一列要丢掉的底栏噪音（见 `profile.rs::Profile::activity_noise`）。
 # 每条整段匹配一段 ` · ` 切开的文字（开头的 `⏵⏵`、`←` 这类符号去掉后再比一次）。都是本机真实看板上抄下来的（claude 2.1.33x，
````

`profiles/codex.toml`

````diff
@@ busy_pattern = "esc to interrupt|tab to queue|· [⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏
 # 中文，codex 当成一段字面字符串收下，模型看得到。
 note_args = ["-c", "developer_instructions={note}"]
+# 新会话空输入框里的占位符（2026-09 0.163、2027-01 0.180 都是这一句）。
+ready_pattern = '(?m)^› Ask Codex to do anything\s*$'
+# 最后一行：登录菜单 / 信任文件夹（2027-01，0.180 实拍）。
+ask_pattern = '(?m)^\s*(?:Press enter to continue|enter continue · esc back · ⌃c quit)\s*\z'
 # 守护进程重启后接回这个目录下最近一次交互对话，跟 claude 的 `--continue`
 # 一个意思（同目录多个会话怎么分见 `last_sessions::continue_flags`）。
````

`src/daemon.rs`

````diff
@@ struct MeshInbox {
 }
 
-type AgentSampler = crate::sys::load::Sampler<(crate::sys::load::MachineLoad, Vec<String>)>;
+/// 一次读齐：负载，和现在能开会话的 agent（各自登录了没有）。
+#[derive(Debug, Clone, Default)]
+struct Reading {
+    machine: crate::sys::load::MachineLoad,
+    agents: Vec<crate::mesh::task::choose::AgentOffer>,
+}
+
+type AgentSampler = crate::sys::load::Sampler<Reading>;
+
+/// 问一个 agent 登录了没有，最多等多久。
+const SIGNED_IN_TIMEOUT: Duration = Duration::from_secs(3);
 
 fn agent_sampler(profiles_dir: PathBuf, secrets: Arc<Mutex<SecretStore>>) -> AgentSampler {
@@ fn agent_sampler(profiles_dir: PathBuf, secrets: Arc<Mutex<SecretStore>>) -> Age
             };
             let agents = ready_agents(&all, &|n| keyed.contains(n), &command_exists);
-            (crate::sys::load::read_machine(), agents)
+            // 查登录要起进程：几个并排问，跟读负载也并排。
+            std::thread::scope(|s| {
+                let hs: Vec<_> = agents
+                    .into_iter()
+                    .map(|name| {
+                        let p = all.iter().find(|p| p.name == name).cloned();
+                        s.spawn(move || crate::mesh::task::choose::AgentOffer {
+                            signed_in: p.and_then(|p| {
+                                p.signed_in(&|c| {
+                                    crate::sys::load::exit_ok(c, SIGNED_IN_TIMEOUT)
+                                })
+                            }),
+                            name,
+                        })
+                    })
+                    .collect();
+                let machine = crate::sys::load::read_machine();
+                let agents = hs.into_iter().filter_map(|h| h.join().ok()).collect();
+                Reading { machine, agents }
+            })
         }),
     )
@@ impl crate::mesh::deliver::Inbox for MeshInbox {
 
     fn load(&self) -> Option<crate::proto::PeerLoad> {
-        let (machine, agents) = self.load.latest()?;
+        let (r, age) = self.load.latest()?;
         Some(crate::proto::PeerLoad {
-            machine,
+            machine: r.machine,
+            age_s: Some(u32::try_from(age.as_secs()).unwrap_or(u32::MAX)),
             projects: self
                 .projects()
@@ impl crate::mesh::deliver::Inbox for MeshInbox {
                 .map(|p| p.to_string_lossy().into_owned())
                 .collect(),
-            agents,
+            // 确定没登录的不算「现在就能开」。
+            agents: r
+                .agents
+                .into_iter()
+                .filter(|a| a.signed_in != Some(false))
+                .map(|a| a.name)
+                .collect(),
         })
     }
````

`src/i18n.rs`

````diff
@@ pub mod msg {
     }
 
+    /// 负载那一行后面的岁数。
+    pub fn mesh_load_age(lang: Lang, age_s: u32) -> String {
+        let m = age_s / 60;
+        if m == 0 {
+            t!(lang, en: format!(" ({age_s} s ago)"), zh: format!("（{age_s} 秒前的）"))
+        } else {
+            t!(lang, en: format!(" ({m} min ago)"), zh: format!("（{m} 分钟前的）"))
+        }
+    }
+
+    pub fn mesh_load_age_unknown(lang: Lang) -> String {
+        t!(lang, en: " (may be old)".to_string(), zh: "（可能是旧数）".to_string())
+    }
+
     pub fn task_none(lang: Lang) -> String {
         t!(lang, en: "No tasks".to_string(), zh: "没有任务".to_string())
````

`src/mesh/cli.rs`

````diff
@@ fn load_line(lang: Lang, load: Option<&crate::proto::PeerLoad>, is_me: bool) ->
         msg::mesh_load_unknown(lang)
     } else {
-        format!("    {}", parts.join(" · "))
+        let age = match l.age_s {
+            None => msg::mesh_load_age_unknown(lang),
+            Some(a) if u64::from(a) > crate::sys::load::STALE_AFTER.as_secs() => {
+                msg::mesh_load_age(lang, a)
+            }
+            Some(_) => String::new(),
+        };
+        format!("    {}{age}", parts.join(" · "))
     }
 }
````

`src/mesh/deliver.rs`

````diff
@@ fn clean_load(mut l: PeerLoad) -> PeerLoad {
 /// 在线的每台并排问一句加密的 `StatusRequest`，最多等 3 秒；没回话的也算
 /// 不在线，只有名字。**问的时候不攥着锁。**
+///
+/// 答复从不等新读数（攥着锁），所以放久了的电脑头一回报的是很旧的一份，同时在
+/// 后台重读。看见旧的就隔一小会儿再问一轮；还旧就带着岁数显示。
 pub fn peers(mesh: &Mutex<Mesh>, net: &dyn Net) -> Result<Vec<PeerView>, MeshProblem> {
+    peers_twice(mesh, net, REASK_AFTER)
+}
+
+/// 两轮之间隔多久：够 `read_machine` 和查登录跑完。
+pub const REASK_AFTER: Duration = Duration::from_secs(2);
+
+fn peers_twice(
+    mesh: &Mutex<Mesh>,
+    net: &dyn Net,
+    wait: Duration,
+) -> Result<Vec<PeerView>, MeshProblem> {
+    let first = ask_peers(mesh, net)?;
+    let old = |p: &PeerView| {
+        let age = p.load.as_ref().and_then(|l| l.age_s);
+        age.is_some_and(|a| u64::from(a) > crate::sys::load::STALE_AFTER.as_secs())
+    };
+    if !first.iter().any(old) {
+        return Ok(first);
+    }
+    std::thread::sleep(wait);
+    let second = ask_peers(mesh, net)?;
+    // 第二轮没问到的，留着第一轮的。
+    Ok(second
+        .into_iter()
+        .map(|p| match first.iter().find(|f| f.name == p.name && f.online) {
+            Some(f) if !p.online => f.clone(),
+            _ => p,
+        })
+        .collect())
+}
+
+fn ask_peers(mesh: &Mutex<Mesh>, net: &dyn Net) -> Result<Vec<PeerView>, MeshProblem> {
     let online: HashSet<String> = net.peers().unwrap_or_default().into_iter().collect();
     let (members, mine, asks) = {
````

`src/mesh/mod.rs`

````diff
@@ pub fn worst_case(req: &crate::proto::Request) -> Option<std::time::Duration> {
         // 并排广播新名单，再看一眼现状。
         R::MeshRemove { .. } | R::MeshRename { .. } => call + call,
-        R::MeshPeers => call + deliver::STATUS_ASK_TIMEOUT,
+        // 有人报的数字旧就再问一轮。
+        R::MeshPeers => (call + deliver::STATUS_ASK_TIMEOUT) * 2 + deliver::REASK_AFTER,
         // 中转回 `Busy` 时换个 id 再问一次。
         R::MeshSend { .. } => deliver::SEND_ASK_TIMEOUT * 2,
````

`src/mesh/task.rs`

````diff
@@ 
 //!
 //! **活跟留言一样不带执行权**，只是一段文字。
+pub mod choose;
+
 use std::collections::{HashMap, HashSet};
 use std::sync::{Arc, Mutex};
````

`src/mesh/task/choose.rs` (new file)

````rust
//! 挑电脑。纯函数：同样的情况永远挑出同一台。规则见 spec「怎么挑电脑」。
use std::cmp::Reverse;

use serde::{Deserialize, Serialize};

use crate::sys::load::MachineLoad;

/// 没指定、也没有上次用的，就用它（spec「用起来的样子」）。
pub const DEFAULT_AGENT: &str = "claude";

/// `--on` / `--gpu` / `--os` / `--agent`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Need {
    pub on: Option<String>,
    pub gpu: bool,
    /// `std::env::consts::OS` 的写法：macos / linux / windows。
    pub os: Option<String>,
    pub agent: Option<String>,
}

/// 一台电脑上一个能自动派活的 agent。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOffer {
    pub name: String,
    /// `None` = 问不出来（没有查登录的命令，或者命令没跑成）。
    pub signed_in: Option<bool>,
}

/// 一台电脑对「这个项目你现在能接吗」的回答。数字都是刚读的。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Offer {
    pub os: String,
    pub machine: MachineLoad,
    pub agents: Vec<AgentOffer>,
    /// 这台在这个项目里上次用的 agent；没用过就是 `None`（**不**拿全局的凑）。
    pub last_agent: Option<String>,
    pub has_project: bool,
    pub project_busy: bool,
    /// 整台电脑上正在干活的会话数。
    pub working: u32,
    pub restarting: bool,
}

/// 一台电脑为什么没选上。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Why {
    NoSuchComputer,
    Offline,
    SwitchOff,
    NeedsUpdate,
    NoProject,
    NoGpu,
    WrongOs,
    NoAgent(String),
    NotSignedIn(String),
    Restarting,
    ProjectBusy,
    LowMemory(u8),
}

impl Why {
    /// 等一等就会好：排队，不算失败。
    pub fn waits(&self) -> bool {
        matches!(self, Why::Restarting | Why::ProjectBusy | Why::LowMemory(_))
    }
}

/// 空闲内存低于这个数就不接新活。
pub const MIN_FREE_PERCENT: u8 = 15;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Offer(Offer),
    /// 没问到，原因是 `Offline` / `SwitchOff` / `NeedsUpdate`。
    No(Why),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    pub is_me: bool,
    pub answer: Answer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    /// 在 `candidates` 里的下标。
    pub index: usize,
    pub agent: String,
    pub free_percent: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    Go(Pick),
    /// 有电脑只是眼下忙：排队。
    Wait(Vec<(String, Why)>),
    No(Vec<(String, Why)>),
}

/// 这台上该用哪个 agent。上次用的那个不能自动派活（没有就绪标记）就不算数。
fn agent_for(offer: &Offer, need: &Need, default_agent: &str) -> String {
    need.agent
        .clone()
        .or_else(|| {
            offer
                .last_agent
                .clone()
                .filter(|a| offer.agents.iter().any(|o| o.name == *a))
        })
        .unwrap_or_else(|| default_agent.to_string())
}

/// 一台电脑行不行。检查的顺序就是 spec 里的顺序，报的是第一条不满足的。
fn check(c: &Candidate, need: &Need, default_agent: &str) -> Result<String, Why> {
    let o = match &c.answer {
        Answer::No(w) => return Err(w.clone()),
        Answer::Offer(o) => o,
    };
    if !o.has_project {
        return Err(Why::NoProject);
    }
    if need.gpu && o.machine.gpu.is_none() {
        return Err(Why::NoGpu);
    }
    if need.os.as_ref().is_some_and(|os| *os != o.os) {
        return Err(Why::WrongOs);
    }
    let agent = agent_for(o, need, default_agent);
    match o.agents.iter().find(|a| a.name == agent) {
        None => return Err(Why::NoAgent(agent)),
        // 问不出来（`None`）不拦：拦了就是拿「不知道」当「没登录」。
        Some(a) if a.signed_in == Some(false) => return Err(Why::NotSignedIn(agent)),
        Some(_) => {}
    }
    if o.restarting {
        return Err(Why::Restarting);
    }
    if o.project_busy {
        return Err(Why::ProjectBusy);
    }
    match o.machine.mem_free_percent {
        Some(f) if f < MIN_FREE_PERCENT => Err(Why::LowMemory(f)),
        _ => Ok(agent),
    }
}

pub fn choose(candidates: &[Candidate], need: &Need, default_agent: &str) -> Choice {
    if let Some(on) = &need.on {
        if !candidates.iter().any(|c| c.name == *on) {
            return Choice::No(vec![(on.clone(), Why::NoSuchComputer)]);
        }
    }
    let mut fit = Vec::new();
    let mut out = Vec::new();
    for (index, c) in candidates.iter().enumerate() {
        if need.on.as_ref().is_some_and(|on| *on != c.name) {
            continue;
        }
        match (check(c, need, default_agent), &c.answer) {
            (Ok(agent), Answer::Offer(o)) => {
                // 读不到的内存、负载排在读得到的后面。名字只为了让平局也有定数。
                let rank = (
                    o.working,
                    Reverse(o.machine.mem_free_percent),
                    o.machine.load_percent.unwrap_or(u32::MAX),
                    !c.is_me,
                    c.name.clone(),
                );
                let pick = Pick { index, agent, free_percent: o.machine.mem_free_percent };
                fit.push((rank, pick));
            }
            (Ok(_), Answer::No(w)) => out.push((c.name.clone(), w.clone())),
            (Err(w), _) => out.push((c.name.clone(), w)),
        }
    }
    if let Some((_, pick)) = fit.into_iter().min_by(|a, b| a.0.cmp(&b.0)) {
        return Choice::Go(pick);
    }
    if out.iter().any(|(_, w)| w.waits()) {
        Choice::Wait(out)
    } else {
        Choice::No(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::load::Gpu;

    fn offer() -> Offer {
        Offer {
            os: "linux".into(),
            machine: MachineLoad {
                mem_free_percent: Some(50),
                load_percent: Some(50),
                ..MachineLoad::default()
            },
            agents: vec![
                AgentOffer { name: "claude".into(), signed_in: Some(true) },
                AgentOffer { name: "codex".into(), signed_in: None },
            ],
            last_agent: None,
            has_project: true,
            project_busy: false,
            working: 1,
            restarting: false,
        }
    }

    fn pc(name: &str, f: impl FnOnce(&mut Offer)) -> Candidate {
        let mut o = offer();
        f(&mut o);
        Candidate { name: name.into(), is_me: name == "me", answer: Answer::Offer(o) }
    }

    fn no(name: &str, w: Why) -> Candidate {
        Candidate { name: name.into(), is_me: false, answer: Answer::No(w) }
    }

    fn picked(c: &[Candidate], need: &Need) -> (String, String) {
        match choose(c, need, "claude") {
            Choice::Go(p) => (c[p.index].name.clone(), p.agent),
            other => panic!("该挑得出来：{other:?}"),
        }
    }

    #[test]
    fn every_reason_to_leave_a_computer_out() {
        let any = Need::default();
        let gpu = Need { gpu: true, ..Need::default() };
        let mac = Need { os: Some("macos".into()), ..Need::default() };
        let kimi = Need { agent: Some("kimi".into()), ..Need::default() };
        let cases: Vec<(Candidate, &Need, Why)> = vec![
            (no("a", Why::Offline), &any, Why::Offline),
            (no("a", Why::SwitchOff), &any, Why::SwitchOff),
            (no("a", Why::NeedsUpdate), &any, Why::NeedsUpdate),
            (pc("a", |o| o.has_project = false), &any, Why::NoProject),
            (pc("a", |_| {}), &gpu, Why::NoGpu),
            (pc("a", |_| {}), &mac, Why::WrongOs),
            (pc("a", |_| {}), &kimi, Why::NoAgent("kimi".into())),
            (
                pc("a", |o| o.agents[0].signed_in = Some(false)),
                &any,
                Why::NotSignedIn("claude".into()),
            ),
            (pc("a", |o| o.restarting = true), &any, Why::Restarting),
            (pc("a", |o| o.project_busy = true), &any, Why::ProjectBusy),
            (pc("a", |o| o.machine.mem_free_percent = Some(14)), &any, Why::LowMemory(14)),
        ];
        for (c, need, why) in cases {
            let want = vec![("a".to_string(), why.clone())];
            let got = choose(&[c], need, "claude");
            let want = if why.waits() { Choice::Wait(want) } else { Choice::No(want) };
            assert_eq!(got, want);
        }
    }

    #[test]
    fn the_first_unmet_rule_is_the_one_reported() {
        let c = pc("a", |o| {
            o.has_project = false;
            o.project_busy = true;
        });
        assert_eq!(
            choose(&[c], &Need::default(), "claude"),
            Choice::No(vec![("a".into(), Why::NoProject)])
        );
    }

    #[test]
    fn each_ranking_level_decides_when_the_ones_above_tie() {
        let any = Need::default();
        // 会话少的赢，哪怕内存少、负载高。
        let c = [
            pc("me", |o| o.machine.mem_free_percent = Some(90)),
            pc("b", |o| {
                o.working = 0;
                o.machine.mem_free_percent = Some(20);
                o.machine.load_percent = Some(300);
            }),
        ];
        assert_eq!(picked(&c, &any).0, "b");
        // 会话一样：内存多的赢，哪怕负载高。
        let c = [
            pc("me", |_| {}),
            pc("b", |o| {
                o.machine.mem_free_percent = Some(51);
                o.machine.load_percent = Some(300);
            }),
        ];
        assert_eq!(picked(&c, &any).0, "b");
        // 内存也一样：负载低的赢。
        let c = [pc("me", |_| {}), pc("b", |o| o.machine.load_percent = Some(49))];
        assert_eq!(picked(&c, &any).0, "b");
        // 全一样：本机。
        let c = [pc("b", |_| {}), pc("me", |_| {})];
        assert_eq!(picked(&c, &any).0, "me");
        // 都不是本机：按名字，顺序换了结果不变。
        let (x, y) = (pc("x", |_| {}), pc("y", |_| {}));
        assert_eq!(picked(&[x.clone(), y.clone()], &any).0, "x");
        assert_eq!(picked(&[y, x], &any).0, "x");
    }

    #[test]
    fn unknown_numbers_do_not_exclude_but_rank_last() {
        let c = [
            pc("me", |o| o.machine = MachineLoad::default()),
            pc("b", |o| o.machine.mem_free_percent = Some(15)),
        ];
        assert_eq!(picked(&c, &Need::default()).0, "b");
        assert_eq!(picked(&c[..1], &Need::default()).0, "me");
    }

    #[test]
    fn the_agent_is_asked_for_then_last_used_then_the_default() {
        let any = Need::default();
        let codex = Need { agent: Some("codex".into()), ..Need::default() };
        assert_eq!(picked(&[pc("a", |_| {})], &any).1, "claude");
        assert_eq!(picked(&[pc("a", |o| o.last_agent = Some("codex".into()))], &any).1, "codex");
        // 上次用的不能自动派活：退回默认的，不拿它拦这台。
        assert_eq!(picked(&[pc("a", |o| o.last_agent = Some("shell".into()))], &any).1, "claude");
        assert_eq!(picked(&[pc("a", |_| {})], &codex).1, "codex");
    }

    #[test]
    fn on_looks_at_that_computer_only_by_the_same_rules() {
        let on = |n: &str| Need { on: Some(n.into()), ..Need::default() };
        let c = [pc("me", |o| o.working = 0), pc("b", |o| o.project_busy = true)];
        assert_eq!(
            choose(&c, &on("b"), "claude"),
            Choice::Wait(vec![("b".into(), Why::ProjectBusy)])
        );
        assert_eq!(
            choose(&c, &on("nope"), "claude"),
            Choice::No(vec![("nope".into(), Why::NoSuchComputer)])
        );
    }

    /// 一台关机、一台在忙：等忙的那台，不因为关机那台就整个失败。
    #[test]
    fn one_busy_computer_is_enough_to_wait() {
        let c = [no("off", Why::Offline), pc("b", |o| o.project_busy = true)];
        assert!(matches!(choose(&c, &Need::default(), "claude"), Choice::Wait(w) if w.len() == 2));
    }

    #[test]
    fn a_gpu_satisfies_gpu() {
        let c = [pc("a", |o| o.machine.gpu = Some(Gpu::default()))];
        let gpu = Need { gpu: true, os: Some("linux".into()), ..Need::default() };
        assert_eq!(picked(&c, &gpu).0, "a");
    }
}
````

`src/profile.rs`

````diff
@@ pub struct Profile {
     #[serde(default)]
     pub ask_pattern: Option<String>,
+    /// 一个**刚开、还没说过话**的会话，输入框出来时屏幕上一定有的串。派来的
+    /// 任务只在看见它之后才送进去：登录、信任文件夹、选颜色那些画面上没有它，
+    /// 字就不会被打进去。没写 = 这个 agent 不能自动派活。只写实测过的。
+    #[serde(default)]
+    pub ready_pattern: Option<String>,
+    /// 问「登录了吗」的命令，退出码 0 = 登录了。跟 `login` 分开：写了
+    /// `login` 就会在没有浏览器的机器上拦住开会话，那是另一件事。
+    /// 没写就用 `login.status`；两个都没有 = 不知道。
+    #[serde(default)]
+    pub login_check: Vec<String>,
     /// agent 自己底栏上的「噪音」：每一行都一样、说明不了它此刻在干什么的那几段
     /// （claude 的 `bypass permissions on`、`? for shortcuts`、`← 4 agents`……）。
@@ impl Profile {
     }
 
+    pub fn ready_regex(&self) -> Result<Option<regex::Regex>> {
+        self.ready_pattern
+            .as_deref()
+            .map(|p| {
+                regex::Regex::new(p).with_context(|| format!("ready_pattern 不是合法正则: {p}"))
+            })
+            .transpose()
+    }
+
+    /// 登录了没有；`None` = 没有命令可问。
+    pub fn signed_in(&self, run: &dyn Fn(&[String]) -> Option<bool>) -> Option<bool> {
+        let cmd = if self.login_check.is_empty() {
+            self.login.as_ref().map(|l| l.status.as_slice()).unwrap_or_default()
+        } else {
+            &self.login_check
+        };
+        if cmd.is_empty() { None } else { run(cmd) }
+    }
+
     pub fn ask_regex(&self) -> Result<Option<regex::Regex>> {
         match &self.ask_pattern {
````

`src/proto.rs`

````diff
@@ pub struct PeerLoad {
     /// 装好了、现在就能开会话的 agent 的 profile 名。
     pub agents: Vec<String>,
+    /// 上面那些数字是几秒前读的。`None` = 那台的 dct 旧，没说。
+    pub age_s: Option<u32>,
 }
 
````

`src/sys/load.rs`

````diff
@@ pub fn load_percent(load: f64, cores: u32) -> Option<u32> {
 // ---------- 读 ----------
 
+/// 跑一条只回答「是不是」的命令：退出码 0 = 是，别的 = 不是；
+/// 起不来、超时 = `None`。
+pub fn exit_ok(argv: &[String], timeout: Duration) -> Option<bool> {
+    // Windows 上 npm 装的是 `.cmd`，不能直接起，要过这一层。
+    let argv = crate::sys::shell::launch_argv(argv);
+    let (cmd, args) = argv.split_first()?;
+    let mut c = Command::new(cmd);
+    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
+    crate::sys::proc::no_console(&mut c);
+    let mut child = c.spawn().ok()?;
+    let deadline = Instant::now() + timeout;
+    loop {
+        match child.try_wait() {
+            Ok(Some(s)) => return Some(s.success()),
+            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
+            _ => {
+                let _ = child.kill();
+                let _ = child.wait();
+                return None;
+            }
+        }
+    }
+}
+
 /// 跑一条只读命令拿它的标准输出；超时就杀掉。命令缺、退出码非零都是 `None`。
 fn run_limited(cmd: &mut Command, timeout: Duration) -> Option<String> {
@@ impl<T: Clone + Send + 'static> Sampler<T> {
     }
 
-    /// 手上的那一份（还没读到过是 `None`）。从不等。
-    pub fn latest(&self) -> Option<T> {
+    /// 手上的那一份和它几秒前读的（还没读到过是 `None`）。从不等。
+    pub fn latest(&self) -> Option<(T, Duration)> {
         let now = (self.clock)();
         let mut st = self.shared.lock();
-        let value = st.value.as_ref().map(|(v, _)| v.clone());
+        let value = st
+            .value
+            .as_ref()
+            .map(|(v, at)| (v.clone(), now.saturating_duration_since(*at)));
         let fresh = st
             .value
@@ impl<T: Clone + Send + 'static> Sampler<T> {
     }
 
+    /// 不超过 `STALE_AFTER` 的一份；手上的旧了就等后台读完，最多等 `wait`。
+    /// 等不到是 `None`，**不拿旧的充数**。会等，绝不能在 `Mesh` 锁里调。
+    pub fn fresh(&self, wait: Duration) -> Option<T> {
+        let deadline = Instant::now() + wait;
+        loop {
+            match self.latest() {
+                Some((v, age)) if age <= STALE_AFTER => return Some(v),
+                _ => {}
+            }
+            let left = deadline.checked_duration_since(Instant::now())?;
+            let st = self.shared.lock();
+            if st.refreshing {
+                drop(self.shared.done.wait_timeout(st, left).unwrap_or_else(|e| e.into_inner()));
+            } else {
+                // 读的线程没起来，或者刚读完：别空转。
+                drop(st);
+                std::thread::sleep(Duration::from_millis(10).min(left));
+            }
+        }
+    }
+
     /// 等后台那一次读完（测试用，省得睡着等）。
     #[cfg(test)]
````

`vscode/src/protocol.ts`

````diff
@@ export interface PeerLoad {
   projects: string[];
   agents: string[];
+  /** 这些数字是几秒前读的；没有 = 那台的 dct 旧。 */
+  age_s?: number | null;
 }
 
````


- [ ] **Step 4: run.** `cargo test --lib`, clippy, and in `vscode/` `npm test && npm run typecheck`. All pass.
- [ ] **Step 5: commit.** `git add -A && git commit -m "feat(mesh): fresh load readings, sign-in checks and a pure rule for choosing a computer"`

## Task 3: Sessions that know which task they were opened for

**Files:** `src/session.rs`, `src/last_sessions.rs`, `src/daemon.rs`.

**Consumes:** `Profile::ready_regex`.

**Produces:**

````rust
impl SessionManager {
    pub fn create_for_task(&self, dir: &Path, profile_name: &str, secret: Option<&str>, profiles: &[Profile], task: &str) -> Result<u32>;
    pub fn restore_tasked(&self, dir: &Path, profile_name: &str, secret: Option<&str>, profiles: &[Profile], resume: bool, restore_tag: Option<&str>, conversation: Option<&str>, want_id: Option<u32>, task: Option<&str>) -> Result<u32>;
    pub fn task_of(&self, id: u32) -> Option<String>;
    pub fn at_input(&self, id: u32) -> bool;
    pub fn agent_lang(&self) -> crate::i18n::Lang;
}
// src/last_sessions.rs: RecordedSession.task: Option<String>
````

The key is `"<endpoint of the computer that sent the task>/<task id>"`. Such a session does not send the ordinary "finished" notice: the task has its own.

- [ ] **Step 1: failing tests.**

`src/session.rs`

````diff
@@ mod tests {
     }
 
+    /// 派来的任务只在输入框真的出来之后才送：屏幕看着空闲、却停在登录或信任
+    /// 文件夹上的，一个字都不能打。没写 `ready_pattern` 的永远不行。
+    #[test]
+    #[cfg(unix)]
+    fn at_input_needs_to_see_the_input_box() {
+        let mk = |name: &str, script: &str, ready: &str| {
+            Profile::from_toml(&crate::sys::testing::toml_with_sh(&format!(
+                r#"
+                name = "{name}"
+                command = ["/bin/sh", "-c", '{script}', "sh"]
+                is_agent = false
+                busy_pattern = "BUSY"
+                {ready}
+                "#
+            )))
+            .unwrap()
+        };
+        let mgr = SessionManager::new();
+        mgr.set_type_waits_for_test(Duration::ZERO, Duration::ZERO, Duration::ZERO);
+        let ready = r#"ready_pattern = "BOX""#;
+        mgr.register_profile(mk("login", "stty -icanon; printf LOGIN; cat", ready));
+        mgr.register_profile(mk("plain", "stty -icanon; printf BOX; cat", ""));
+        mgr.register_profile(mk("box", "stty -icanon; printf BOX; cat", ready));
+        let dir = tempfile::tempdir().unwrap();
+        let open = |p: &str| mgr.create(dir.path(), p, None, &[]).unwrap();
+        let (login, plain, boxed) = (open("login"), open("plain"), open("box"));
+        let deadline = Instant::now() + Duration::from_secs(5);
+        while !(mgr.at_input(boxed) && mgr.ready_for_keys(login) && mgr.ready_for_keys(plain)) {
+            assert!(Instant::now() < deadline);
+            mgr.tick();
+            sleep(Duration::from_millis(50));
+        }
+        assert!(!mgr.at_input(login));
+        assert!(!mgr.at_input(plain));
+    }
+
+    /// 任务的 key 跟着清单走：重启接回来还认得出「这是派出来干活的」。
+    #[test]
+    fn a_task_key_is_written_to_the_list_and_comes_back() {
+        let list = tempfile::tempdir().unwrap().keep().join("last-sessions.toml");
+        let mgr = SessionManager::new();
+        mgr.set_last_sessions_path(list.clone());
+        mgr.register_profile(fake_agent());
+        let repo = init_repo();
+        let id = mgr.create_for_task(repo.path(), "fake", None, &[], "k1").unwrap();
+        assert_eq!(mgr.task_of(id).as_deref(), Some("k1"));
+        let rec = crate::last_sessions::load(&list).remove(0);
+        assert_eq!(rec.task.as_deref(), Some("k1"));
+
+        let again = SessionManager::new();
+        again.register_profile(fake_agent());
+        let back = again
+            .restore_tasked(
+                &rec.dir, &rec.profile, None, &[], false, None, None, rec.id, rec.task.as_deref(),
+            )
+            .unwrap();
+        assert_eq!((back, again.task_of(back).as_deref()), (id, Some("k1")));
+    }
+
     /// 停在弹框上等人的会话，dct 永远不替用户往里打字（交接、催停、留言都
     /// 一样）：弹框里一个回车就是替用户做了选择——Claude 信任框默认选中的是
````


- [ ] **Step 2: run.** `cargo test --lib session::` does not compile: `create_for_task` and `at_input` are missing.
- [ ] **Step 3: implement.** `RecordedSession` literals in the tests of `src/last_sessions.rs` get `task: None,`.

`src/daemon.rs`

````diff
@@ fn restore_sessions_with(
             Some(record.tag.as_str())
         };
-        let resumed = mgr.restore(
+        let resumed = mgr.restore_tasked(
             &record.dir,
             &record.profile,
@@ fn restore_sessions_with(
             record.conversation_id.as_deref(),
             record.id,
+            record.task.as_deref(),
         );
         if let Ok(id) = resumed {
@@ fn watch_resumed_by_id(
                         // 换一个新编号：重启后补投递的「继续」是按旧编号排的队，
                         // 新开的对话不该收到它（见 `resume_notes::step`）。
-                        let reason = match mgr.create_resuming(
+                        let reason = match mgr.restore_tasked(
                             &r.dir,
                             &r.profile,
@@ fn watch_resumed_by_id(
                             tag,
                             None,
+                            None,
+                            r.task.as_deref(),
                         ) {
                             Ok(_) => SessionResumeSkipReason::ConversationGone,
````

`src/last_sessions.rs`

````diff
@@ pub struct RecordedSession {
     #[serde(default, skip_serializing_if = "std::ops::Not::not")]
     pub unused: bool,
+    /// 派来的任务的 key（`SessionManager::task_of`）。
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub task: Option<String>,
 }
 
````

`src/session.rs`

````diff
@@ struct Session {
     /// 弹框等人时屏幕上一定有的串（profile 的 `ask_pattern`），见 `classify`。
     ask_re: Option<regex::Regex>,
+    /// 新会话的输入框出来了（profile 的 `ready_pattern`），见 `at_input`。
+    ready_re: Option<regex::Regex>,
+    /// 这个会话是哪个派来的任务开的。带着它的会话不能再派任务，所以跟着
+    /// `last-sessions.toml` 走，重启接回来还在。
+    task: Option<String>,
     /// profile 的 `activity_noise`，同上在 `create()` 里编译一次。`list()`
     /// 拿它洗掉看板 activity 那一列里的底栏噪音（`clean_activity`）。
@@ impl SessionManager {
     }
 
+    /// dct 说给 agent 的话用哪种语言。
+    pub fn agent_lang(&self) -> crate::i18n::Lang {
+        *recover(self.agent_lang.lock())
+    }
+
     /// 那段说明用哪种语言，见 `agent_lang` 字段。
     pub fn set_agent_lang(&self, lang: crate::i18n::Lang) {
@@ impl SessionManager {
                     held_messages: marks.held.get(&s.id).cloned().unwrap_or_default(),
                     unused: !s.submitted,
+                    task: s.task.clone(),
                 })
             })
@@ impl SessionManager {
         profiles: &[Profile],
     ) -> Result<u32> {
-        self.create_inner(dir, profile_name, secret, profiles, false, None, None, None)
+        self.create_inner(dir, profile_name, secret, profiles, false, None, None, None, None)
     }
 
@@ impl SessionManager {
             conversation,
             None,
+            None,
+        )
+    }
+
+    /// 给派来的任务开一个新会话。key 在会话出现在名册上的同一刻就带着。
+    pub fn create_for_task(
+        &self,
+        dir: &Path,
+        profile_name: &str,
+        secret: Option<&str>,
+        profiles: &[Profile],
+        task: &str,
+    ) -> Result<u32> {
+        self.create_inner(
+            dir, profile_name, secret, profiles, false, None, None, None, Some(task),
         )
     }
 
+    /// 这个会话是哪个派来的任务开的（任务的 key）。
+    pub fn task_of(&self, id: u32) -> Option<String> {
+        self.with_session(id, |s| Ok(s.task.clone())).ok().flatten()
+    }
+
+    /// 新会话的输入框看得见了，而且现在能替人打字。没写 `ready_pattern` 的
+    /// agent 永远是「不」。
+    pub fn at_input(&self, id: u32) -> bool {
+        let shown = self
+            .with_session(id, |s| {
+                Ok(s.state != SessionState::Asking
+                    && s.ready_re.as_ref().is_some_and(|r| r.is_match(&s.pty.screen_text())))
+            })
+            .unwrap_or(false);
+        shown && self.ready_for_keys(id)
+    }
+
     /// 同 `create_resuming`，另外尽量沿用记下来的会话编号 `want_id`（重启前
     /// 的「3 号」重启后还是 3 号）。号已经被占了、或者是 0，就照常发新号。
@@ impl SessionManager {
         conversation: Option<&str>,
         want_id: Option<u32>,
+    ) -> Result<u32> {
+        self.restore_tasked(
+            dir, profile_name, secret, profiles, resume, restore_tag, conversation, want_id, None,
+        )
+    }
+
+    /// 同 `restore`，另外把派来的任务的 key 带回去。
+    #[allow(clippy::too_many_arguments)]
+    pub fn restore_tasked(
+        &self,
+        dir: &Path,
+        profile_name: &str,
+        secret: Option<&str>,
+        profiles: &[Profile],
+        resume: bool,
+        restore_tag: Option<&str>,
+        conversation: Option<&str>,
+        want_id: Option<u32>,
+        task: Option<&str>,
     ) -> Result<u32> {
         self.create_inner(
@@ impl SessionManager {
             conversation,
             want_id,
+            task,
         )
     }
@@ impl SessionManager {
         conversation: Option<&str>,
         want_id: Option<u32>,
+        task: Option<&str>,
     ) -> Result<u32> {
         let profile = self.resolve_profile(profile_name, profiles)?;
@@ impl SessionManager {
         let error_re = profile.error_regex()?;
         let ask_re = profile.ask_regex()?;
+        let ready_re = profile.ready_regex()?;
         let noise_re = profile.activity_noise_regexes()?;
         let is_agent = profile.is_agent;
@@ impl SessionManager {
             error_re,
             ask_re,
+            ready_re,
+            task: task.map(str::to_string),
             noise_re,
             pty,
@@ impl SessionManager {
     /// `bridge.rs` 的消费端，见那边 `QUEUE_CAP` 的文档。
     fn maybe_notify(&self, s: &mut Session, kind: EventKind) {
+        // 派来的任务由发起的那台说「完成 / 要你回答」，这里再说一遍就重了。
+        if s.task.is_some() {
+            return;
+        }
         let tx = recover(self.event_tx.lock()).clone();
         if !should_notify(s.is_agent, s.first_input.is_empty(), tx.is_some()) {
````


- [ ] **Step 4: run.** `cargo test --lib` and clippy pass.
- [ ] **Step 5: commit.** `git commit -am "feat(session): remember the task a session was opened for, and see when it takes input"`

## Task 4: Ask, place, open, follow

**Files:** create `src/mesh/task/auto.rs`, `src/mesh/task/auto/tests.rs`. Change `src/mesh/{task,mod,deliver,remote}.rs`, `src/proto.rs`, `src/daemon.rs`, `src/projects.rs`, `src/i18n.rs`, `src/mesh/task/tests.rs`, and the `TaskView` literal in the tests of `src/mesh/task_cli.rs`.

**Consumes:** everything from Tasks 1 to 3.

**Produces:**

````rust
// src/mesh/task/auto.rs
pub fn create(mesh: &Mutex<Mesh>, net: &dyn Net, text: &str, project: &str, need: Need, timeout_s: u64, from_session: Option<u32>) -> Result<(TaskView, TaskReach), MeshProblem>;
pub fn open_tick_catching(mesh: &Mutex<Mesh>);                                    // host, before the branch's `tick`
pub fn place_tick_catching(mesh: &Mutex<Mesh>, net: &dyn Net, asked_at: &mut u64); // originator, own thread
pub fn busy_in(sessions: &[SessionInfo], dir: &str) -> bool;
pub fn project_of(dir: &str) -> &str;
impl Mesh {
    pub fn task_news(&mut self) -> Vec<String>;       // new since last time; also queued for the board
    pub fn take_task_news(&mut self) -> Vec<String>;  // the board takes them, once
}
// src/mesh/deliver.rs, trait Inbox (all with defaults)
fn offer(&self, project: &str) -> crate::mesh::task::choose::Offer;
fn find_project(&self, name: &str) -> Option<PathBuf>;
fn open_session(&self, dir: &Path, agent: &str, key: &str) -> Result<u32, String>;
fn task_sessions(&self) -> Vec<(u32, String)>;
fn at_input(&self, id: u32) -> bool;
fn stop_session(&self, id: u32);
fn lang(&self) -> crate::i18n::Lang;
// src/projects.rs
pub fn own_profile_for(&self, dir: &Path) -> Option<String>;
// src/proto.rs
Request::{TaskNew { text, project, need, timeout_s, from_session }, TaskNews, TaskProbe { project }}
Response::{TaskNews(Vec<String>), TaskOffer(Offer)}
TaskView.{now: Option<TaskNow>, lost: bool, auto: Option<Box<TaskPlace>>}
````

- [ ] **Step 1: failing tests.** `Lab` and `texts` in the branch's tests become `pub(super)` so the new tests can use them. They run two `Mesh`es over a fake network with a fake clock.

`src/daemon.rs`

````diff
@@ mod tests {
     }
 
+    fn pin_repo(inbox: &MeshInbox, home: &Path) {
+        let repo = home.join("proj");
+        std::fs::create_dir(&repo).unwrap();
+        init_repo(&repo);
+        recover(inbox.store.lock()).pin(&repo);
+    }
+
+    /// 探问要过开关；手机页那一路不认。没登录的 agent 报得出来，由派活那头去掉。
+    #[test]
+    fn a_probe_obeys_the_switch_and_says_what_this_computer_can_do() {
+        use crate::mesh::deliver::Inbox;
+        let probe = |p: &str| Request::TaskProbe { project: p.into() };
+        for on in [true, false] {
+            let home = tempfile::tempdir().unwrap();
+            let (inbox, _, _p) = mesh_inbox(home.path(), on);
+            pin_repo(&inbox, home.path());
+            match inbox.remote_call("c-other", probe("proj")) {
+                Response::TaskOffer(o) => {
+                    assert!(on && o.has_project && !o.project_busy);
+                    let agents: Vec<_> =
+                        o.agents.iter().map(|a| (a.name.as_str(), a.signed_in)).collect();
+                    assert_eq!(agents, [("claude", None), ("codex", Some(false))]);
+                }
+                Response::Error(ErrorCode::RemoteControlOff) => assert!(!on),
+                other => panic!("{other:?}"),
+            }
+            assert!(!inbox.offer("没有这个").has_project);
+        }
+        let home = tempfile::tempdir().unwrap();
+        let r = handle_from(Origin::Http, home.path(), probe("proj"));
+        assert!(matches!(r, Response::Error(ErrorCode::RemoteForbidden)), "{r:?}");
+    }
+
+    #[test]
+    fn a_session_opened_for_a_task_carries_its_key() {
+        use crate::mesh::deliver::Inbox;
+        let home = tempfile::tempdir().unwrap();
+        let (inbox, _, _p) = mesh_inbox(home.path(), true);
+        pin_repo(&inbox, home.path());
+        let dir = inbox.find_project("proj").unwrap();
+        let e = inbox.open_session(&dir, "shell", "c-other/a1b2c3").unwrap_err();
+        assert!(e.contains("shell"), "没有就绪标记的不开：{e}");
+        inbox.mgr.register_profile(fake_agent());
+        let id =
+            inbox.mgr.create_for_task(&dir, "daemon-lock-fake", None, &[], "c-other/a1b2c3").unwrap();
+        assert_eq!(inbox.task_sessions(), [(id, "c-other/a1b2c3".to_string())]);
+    }
+
     #[test]
     fn only_ready_agents_are_reported() {
````

`src/i18n.rs`

````diff
@@ mod tests {
             Mesh(crate::proto::MeshProblem::TooManyTasks),
             Mesh(crate::proto::MeshProblem::EmptyText),
+            Mesh(crate::proto::MeshProblem::FromTaskSession),
             Mesh(crate::proto::MeshProblem::TasksLocked("/p".into())),
             Mesh(crate::proto::MeshProblem::BadInviteCode),
````

`src/mesh/deliver.rs`

````diff
@@ pub mod testing {
         /// `Inbox::load` 回的东西。
         pub load: Mutex<Option<PeerLoad>>,
+        /// 项目文件夹。`find_project` / `offer` 从这里找。
+        pub projects: Mutex<Vec<String>>,
+        pub offer: Mutex<crate::mesh::task::choose::Offer>,
+        /// 为派来的活开的会话。测试里的会话一开出来就空闲。
+        pub tagged: Mutex<Vec<(u32, String)>>,
+        /// 输入框出来了的会话。
+        pub at_input: Mutex<HashSet<u32>>,
+        pub stopped: Mutex<Vec<u32>>,
     }
 
@@ pub mod testing {
         }
 
+        fn offer(&self, project: &str) -> crate::mesh::task::choose::Offer {
+            use crate::mesh::task::{auto::busy_in, choose::Offer};
+            let dir = self.find_project(project).map(|d| d.to_string_lossy().into_owned());
+            Offer {
+                has_project: dir.is_some(),
+                project_busy: dir.is_some_and(|d| busy_in(&self.sessions(), &d)),
+                ..self.offer.lock().unwrap().clone()
+            }
+        }
+
+        fn find_project(&self, name: &str) -> Option<PathBuf> {
+            let all = self.projects.lock().unwrap();
+            let hit = |d: &&String| crate::mesh::task::auto::project_of(d) == name;
+            all.iter().find(hit).map(PathBuf::from)
+        }
+
+        fn open_session(&self, dir: &Path, _: &str, key: &str) -> Result<u32, String> {
+            if let Some(Err(e)) = self.fail.lock().unwrap().clone() {
+                return Err(e);
+            }
+            let id = 100 + self.tagged.lock().unwrap().len() as u32;
+            self.add(id, "", &dir.to_string_lossy(), SessionState::Idle, true);
+            self.tagged.lock().unwrap().push((id, key.to_string()));
+            Ok(id)
+        }
+
+        fn task_sessions(&self) -> Vec<(u32, String)> {
+            self.tagged.lock().unwrap().clone()
+        }
+
+        fn at_input(&self, id: u32) -> bool {
+            self.at_input.lock().unwrap().contains(&id)
+        }
+
+        fn stop_session(&self, id: u32) {
+            self.stopped.lock().unwrap().push(id);
+            self.set_state(id, SessionState::Stopped);
+        }
+
         /// 不做授权判定（那是守护进程实现的事，在 `daemon` 里测）；只记账、
         /// 给几种请求回个像样的答复。
@@ pub mod testing {
             match req {
                 Request::List => Response::Sessions(self.sessions()),
+                Request::TaskProbe { project } => Response::TaskOffer(self.offer(&project)),
                 Request::Screens { ids } => Response::Screens {
                     screens: ids
````

`src/mesh/task/auto/tests.rs` (new file)

````rust
use super::super::tests::{texts, Lab};
use super::*;
use crate::mesh::deliver::testing::FakeInbox;
use crate::mesh::store::Store;
use crate::sys::load::MachineLoad;
use choose::{AgentOffer, Offer};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use TaskNow::*;

/// A 派，项目 `proj` 只在 B 上有，B 开着「允许我的其他电脑操作这台」。
fn lab() -> Lab {
    let l = Lab::new();
    able(&l.ia);
    able(&l.ib);
    l.ib.projects.lock().unwrap().push("/w/proj".into());
    switch(&l, true);
    host_b(&l);
    l
}

fn able(i: &FakeInbox) {
    *i.offer.lock().unwrap() = Offer {
        os: "linux".into(),
        machine: MachineLoad { mem_free_percent: Some(68), ..Default::default() },
        agents: vec![AgentOffer { name: "claude".into(), signed_in: Some(true) }],
        ..Default::default()
    };
}

fn switch(l: &Lab, on: bool) {
    Store::at(l.dir.path().join("2")).set_remote_control(on).unwrap();
}

/// 远程调用（探问）要有人执行。
fn host_b(l: &Lab) {
    let ep = l.b.lock().unwrap().endpoint().to_string();
    crate::mesh::remote_host::attach(&l.b, l.ib.clone(), Arc::new(l.hub.net_for(&ep)));
}

fn go(l: &Lab, text: &str) -> TaskView {
    create(&l.a, &l.na, text, "proj", Need::default(), 7200, Some(1)).unwrap().0
}

fn a_view(l: &Lab, id: &str) -> TaskView {
    let v = l.a.lock().unwrap().task_list().0;
    v.into_iter().find(|t| t.id == id && t.sent).unwrap()
}

/// 两边各跑几拍，多了开会话那一步。
fn run(l: &Lab) {
    for _ in 0..3 {
        open_tick(&l.a);
        open_tick(&l.b);
        l.run();
    }
}

fn box_up(l: &Lab, id: u32) {
    l.ib.at_input.lock().unwrap().insert(id);
}

fn opened(l: &Lab) -> usize {
    l.ib.tagged.lock().unwrap().len()
}

/// 过 `secs` 秒，中间每分钟看一眼（空闲是攒出来的）。
fn wait(l: &Lab, secs: u64) {
    for _ in 0..secs.div_ceil(60) {
        l.pass(60);
        run(l);
    }
}

#[test]
fn a_task_opens_a_session_waits_for_the_input_box_and_comes_back() {
    let l = lab();
    let t = go(&l, "改登录页");
    assert_eq!(t.state, TaskState::Queued);
    assert_eq!(t.auto.as_ref().unwrap().computer.as_deref(), Some("B"));
    assert_eq!(t.auto.as_ref().unwrap().free_percent, Some(68));
    run(&l);
    assert_eq!(opened(&l), 1);
    assert_eq!(a_view(&l, &t.id).peer, "B/#100", "派活那头知道是几号会话");
    assert!(texts(&l.ib).is_empty(), "输入框没出来，一个字都不敲");

    box_up(&l, 100);
    run(&l);
    let typed = l.ib.typed();
    assert_eq!(typed.len(), 1);
    assert_eq!(typed[0].0, 100, "敲进新开的，不碰用户自己的 #7");
    assert!(typed[0].1.contains("改登录页\n—\n开工前先看代码"), "{}", typed[0].1);
    assert!(typed[0].1.contains(&format!("dct done {}", t.id)));
    assert_eq!(a_view(&l, &t.id).now, Some(Working));

    // 别的会话不能替交。
    let done = |by| l.b.lock().unwrap().task_done(&t.id, "测试都过了", false, Some(by));
    assert_eq!(done(7).unwrap_err(), MeshProblem::TaskNotYours);
    done(100).unwrap();
    run(&l);
    assert_eq!(a_view(&l, &t.id).state, TaskState::Done);
    assert!(texts(&l.ia)[0].contains("测试都过了"));
}

#[test]
fn the_switch_is_checked_where_the_session_would_open() {
    let l = lab();
    switch(&l, false);
    let t = go(&l, "x");
    assert_eq!(t.state, TaskState::Failed(TaskFail::NoComputer));
    assert!(t.auto.unwrap().why.contains(&("B".into(), Why::SwitchOff)));

    // 不问、直接送过来的，收件那头自己也挡。
    let a_ep = l.a.lock().unwrap().endpoint().to_string();
    let open = |id: &str| Wire::Open {
        id: id.into(),
        attempt: 1,
        project: "proj".into(),
        agent: "claude".into(),
        from: "#1".into(),
        body: "x".into(),
    };
    let ack = l.b.lock().unwrap().take_task(&a_ep, open("aaaaaa"));
    assert_eq!(ack, Some(Ack::Refused { why: TaskRefusal::Cannot(Why::SwitchOff) }));

    // 收下之后、开之前关掉的，也不开。
    switch(&l, true);
    let t = go(&l, "y");
    switch(&l, false);
    run(&l);
    assert_eq!(opened(&l), 0);
    assert_eq!(a_view(&l, &t.id).state, TaskState::Failed(TaskFail::NotOpened));
}

#[test]
fn this_computer_does_not_need_the_switch_or_the_relay() {
    let l = lab();
    l.online(&l.b, false);
    l.ia.projects.lock().unwrap().push("/w/proj".into());
    let t = go(&l, "x");
    assert_eq!(t.auto.unwrap().computer.as_deref(), Some("A"));
    run(&l);
    assert_eq!(l.ia.tagged.lock().unwrap().len(), 1);
}

/// 送到了、回信没回来。
struct Lossy<'a>(&'a dyn Net, AtomicUsize, usize);

impl Net for Lossy<'_> {
    fn peers(&self) -> Result<Vec<String>, LinkError> {
        self.0.peers()
    }
    fn send(&self, to: &str, p: Vec<u8>) -> Result<(), LinkError> {
        self.0.send(to, p)
    }
    fn reply(&self, to: &str, seq: u64, p: Vec<u8>) -> Result<(), LinkError> {
        self.0.reply(to, seq, p)
    }
    fn ask(&self, to: &str, p: Vec<u8>, t: Duration) -> Result<Vec<u8>, LinkError> {
        let r = self.0.ask(to, p, t);
        match self.1.fetch_add(1, SeqCst) == self.2 {
            true => Err(LinkError::Relay(dct_link::LinkError::NoAnswer)),
            false => r,
        }
    }
}

#[test]
fn a_lost_answer_never_opens_a_second_session() {
    let l = lab();
    // 第 0 次是探问，第 1 次是「开会话」。
    let net = Lossy(&l.na, AtomicUsize::new(0), 1);
    let (t, reach) = create(&l.a, &net, "x", "proj", Need::default(), 7200, None).unwrap();
    assert_eq!((t.state, reach), (TaskState::Pending, TaskReach::NoAnswer));
    run(&l);
    assert_eq!(opened(&l), 1);
    assert_eq!(a_view(&l, &t.id).state, TaskState::Queued);
}

/// 回绝过的那一次，同一封的重复件晚到了不能再算数；取消也一样。
#[test]
fn a_late_copy_of_a_refused_or_cancelled_request_opens_nothing() {
    let l = lab();
    let a_ep = l.a.lock().unwrap().endpoint().to_string();
    let take = |w: Wire| l.b.lock().unwrap().take_task(&a_ep, w);
    let open = |id: &str, attempt| Wire::Open {
        id: id.into(),
        attempt,
        project: "proj".into(),
        agent: "claude".into(),
        from: "#1".into(),
        body: "x".into(),
    };
    l.ib.add(8, "", "/w/proj", SessionState::Working, true);
    let busy = Some(Ack::Refused { why: TaskRefusal::Cannot(Why::ProjectBusy) });
    assert_eq!(take(open("aaaaaa", 1)), busy);
    l.ib.set_state(8, SessionState::Idle);
    assert_eq!(take(open("aaaaaa", 1)), busy, "同一次的重复件");
    assert!(matches!(take(open("aaaaaa", 2)), Some(Ack::Accepted { .. })), "重新派来的算数");

    take(Wire::Cancel { id: "bbbbbb".into() });
    assert!(matches!(take(open("bbbbbb", 1)), Some(Ack::Refused { .. })));
}

#[test]
fn a_busy_project_queues_and_goes_out_when_it_is_free() {
    let l = lab();
    let first = go(&l, "一");
    run(&l);
    box_up(&l, 100);
    run(&l);
    // 第一件停着等人：会话不算在忙，可项目还占着。
    l.ib.set_state(100, SessionState::Idle);
    let second = go(&l, "二");
    assert_eq!(second.state, TaskState::Waiting);
    assert!(second.auto.unwrap().why.contains(&("B".into(), Why::ProjectBusy)));
    assert_eq!(second.peer, "");

    let mut asked = 0;
    l.b.lock().unwrap().task_done(&first.id, "ok", false, Some(100)).unwrap();
    place_tick(&l.a, &l.na, &mut asked);
    assert_eq!(a_view(&l, &second.id).state, TaskState::Waiting, "一分钟看一次");
    // 排着队的时候 B 断了一下网：接着排，不算失败。
    l.pass(60);
    l.online(&l.b, false);
    place_tick(&l.a, &l.na, &mut asked);
    assert_eq!(a_view(&l, &second.id).state, TaskState::Waiting);
    l.pass(60);
    l.online(&l.b, true);
    place_tick(&l.a, &l.na, &mut asked);
    assert_eq!(a_view(&l, &second.id).state, TaskState::Queued);
    run(&l);
    assert_eq!(opened(&l), 2);
}

#[test]
fn a_first_run_screen_becomes_needs_you_and_the_text_goes_in_once_later() {
    let l = lab();
    let t = go(&l, "x");
    run(&l);
    l.pass(59);
    run(&l);
    assert_eq!(a_view(&l, &t.id).now, None);
    l.pass(1);
    run(&l);
    assert_eq!(a_view(&l, &t.id).now, Some(NeedsYou));
    assert!(texts(&l.ib).is_empty());
    box_up(&l, 100);
    run(&l);
    assert_eq!(texts(&l.ib).len(), 1);
    assert_eq!(a_view(&l, &t.id).now, Some(Working));
}

#[test]
fn a_question_and_silence_are_told_apart_from_done() {
    let l = lab();
    let t = go(&l, "x");
    run(&l);
    box_up(&l, 100);
    run(&l);
    l.ib.set_state(100, SessionState::Asking);
    run(&l);
    assert_eq!(a_view(&l, &t.id).now, Some(NeedsYou));

    // 闲 5 分钟提醒一次，再闲 5 分钟算停下了没回报。
    l.ib.set_state(100, SessionState::Idle);
    wait(&l, 360);
    assert_eq!(texts(&l.ib).len(), 2, "提醒了一次");
    assert_ne!(a_view(&l, &t.id).now, Some(Quiet));
    l.ib.set_state(100, SessionState::Idle);
    wait(&l, 360);
    let v = a_view(&l, &t.id);
    assert_eq!((v.state, v.now), (TaskState::Delivered, Some(Quiet)));
    // 之后交来的照收。
    l.b.lock().unwrap().task_done(&t.id, "晚了", false, Some(100)).unwrap();
    run(&l);
    assert_eq!(a_view(&l, &t.id).state, TaskState::Done);
}

#[test]
fn three_missed_checks_mean_lost_and_nobody_else_gets_the_task() {
    let l = lab();
    let t = go(&l, "x");
    run(&l);
    l.online(&l.b, false);
    l.ia.projects.lock().unwrap().push("/w/proj".into());
    let mut asked = 0;
    for n in 1..=3 {
        l.pass(60);
        place_tick(&l.a, &l.na, &mut asked);
        place_tick(&l.a, &l.na, &mut asked); // 同一分钟里不多问
        assert_eq!(a_view(&l, &t.id).lost, n == 3, "第 {n} 次");
    }
    assert!(l.ia.tagged.lock().unwrap().is_empty(), "不换一台重做");
    l.online(&l.b, true);
    l.pass(60);
    place_tick(&l.a, &l.na, &mut asked);
    assert!(!a_view(&l, &t.id).lost);
}

/// 会话开好了、编号还没记下就断电：重启接回来之后认得出，不再开一个。
#[test]
fn a_crash_right_after_opening_finds_the_session_again() {
    let mut l = lab();
    let t = go(&l, "x");
    let file = l.dir.path().join("2").join("tasks.json");
    let before = std::fs::read(&file).unwrap();
    open_tick(&l.b);
    std::fs::write(&file, before).unwrap();
    l.reboot_b();
    host_b(&l);
    l.ib.settling.store(true, SeqCst);
    run(&l);
    assert_eq!(opened(&l), 1);
    // 接回来的换了编号也认得。
    l.ib.settling.store(false, SeqCst);
    l.ib.remove(100);
    l.ib.add(200, "", "/w/proj", SessionState::Idle, true);
    l.ib.tagged.lock().unwrap()[0].0 = 200;
    run(&l);
    assert_eq!(opened(&l), 1);
    assert_eq!(a_view(&l, &t.id).peer, "B/#200");
}

#[test]
fn a_session_opened_for_a_task_cannot_send_out_tasks() {
    let l = lab();
    l.ia.tagged.lock().unwrap().push((1, "k".into()));
    let need = Need::default();
    let r = create(&l.a, &l.na, "x", "proj", need, 60, Some(1)).map(|_| ());
    assert_eq!(r, Err(MeshProblem::FromTaskSession));
    let r = assign(&l.a, &l.na, "B/#7", "x", 60, Some(1)).map(|_| ());
    assert_eq!(r, Err(MeshProblem::FromTaskSession), "指名派也不行");
}

#[test]
fn each_piece_of_news_is_told_once_even_across_a_restart() {
    let mut l = lab();
    let t = go(&l, "x");
    let news = |l: &Lab| l.a.lock().unwrap().task_news();
    let first = news(&l);
    assert_eq!(first.len(), 1);
    assert!(first[0].contains(&t.id) && first[0].contains("派给了 B"), "{first:?}");
    run(&l);
    l.pass(60);
    run(&l);
    assert!(news(&l)[0].contains("要你回答"));
    l.reboot_a();
    assert!(news(&l).is_empty());
    // 看板那一份跟着记录走，重启之后照样取得到，取一次就没了。
    assert_eq!(l.a.lock().unwrap().take_task_news().len(), 2);
    assert!(l.a.lock().unwrap().take_task_news().is_empty());
    box_up(&l, 100);
    run(&l);
    assert!(news(&l).is_empty(), "在做不用说");
    l.b.lock().unwrap().task_done(&t.id, "好了", false, Some(100)).unwrap();
    run(&l);
    let done = news(&l);
    assert!(done.len() == 1 && done[0].contains("好了"), "{done:?}");
    assert!(news(&l).is_empty());
}

#[test]
fn stopping_ends_the_session_that_was_opened_for_it() {
    let l = lab();
    let t = go(&l, "x");
    run(&l);
    l.a.lock().unwrap().task_cancel(&t.id, None).unwrap();
    run(&l);
    run(&l);
    assert_eq!(*l.ib.stopped.lock().unwrap(), vec![100], "只停一次");
    assert!(texts(&l.ib).is_empty());
    // 还在排队的：没有谁要通知。
    l.ib.add(8, "", "/w/proj", SessionState::Working, true);
    let t = go(&l, "y");
    assert_eq!(t.state, TaskState::Waiting);
    l.a.lock().unwrap().task_cancel(&t.id, None).unwrap();
    l.pass(60);
    place_tick(&l.a, &l.na, &mut 0);
    assert_eq!(a_view(&l, &t.id).state, TaskState::Cancelled);
}

#[test]
fn a_session_that_cannot_be_opened_fails_with_the_reason() {
    let l = lab();
    *l.ib.fail.lock().unwrap() = Some(Err("没装".into()));
    let t = go(&l, "x");
    run(&l);
    let v = a_view(&l, &t.id);
    assert_eq!(v.state, TaskState::Failed(TaskFail::NotOpened));
    assert_eq!(v.result.as_deref(), Some("没装"));
}

#[test]
fn a_project_is_the_last_part_of_the_path() {
    for d in ["/w/dc-terminal", "/w/dc-terminal/", "C:\\w\\dc-terminal", "dc-terminal"] {
        assert_eq!(project_of(d), "dc-terminal");
    }
}
````

`src/mesh/task/tests.rs`

````diff
@@ const T0: u64 = 1_800_000_000;
 
 /// 两台电脑：A 上有 #1（派活的），B 上有 #7（做活的），都闲着。
-struct Lab {
-    hub: Arc<FakeHub>,
-    a: Arc<Mutex<Mesh>>,
-    b: Arc<Mutex<Mesh>>,
-    ia: Arc<FakeInbox>,
-    ib: Arc<FakeInbox>,
-    na: FakeNet,
-    nb: FakeNet,
-    now: Arc<AtomicU64>,
-    dir: tempfile::TempDir,
-    seeds: Arc<AtomicU64>,
+pub(super) struct Lab {
+    pub hub: Arc<FakeHub>,
+    pub a: Arc<Mutex<Mesh>>,
+    pub b: Arc<Mutex<Mesh>>,
+    pub ia: Arc<FakeInbox>,
+    pub ib: Arc<FakeInbox>,
+    pub na: FakeNet,
+    pub nb: FakeNet,
+    pub now: Arc<AtomicU64>,
+    pub dir: tempfile::TempDir,
+    pub seeds: Arc<AtomicU64>,
 }
 
@@ fn inbox(id: u32) -> Arc<FakeInbox> {
 
 impl Lab {
-    fn new() -> Lab {
+    pub fn new() -> Lab {
         let (ia, ib) = (inbox(1), inbox(7));
         let hub = FakeHub::new();
@@ impl Lab {
     }
 
-    fn online(&self, m: &Arc<Mutex<Mesh>>, on: bool) {
+    pub fn online(&self, m: &Arc<Mutex<Mesh>>, on: bool) {
         let ep = m.lock().unwrap().endpoint().to_string();
         self.hub.set_online(&ep, on);
@@ impl Lab {
 
     /// 两边各跑几拍：敲字、补送。
-    fn run(&self) {
+    pub fn run(&self) {
         for _ in 0..4 {
             tick(&self.a);
@@ impl Lab {
     }
 
-    fn pass(&self, secs: u64) {
+    pub fn pass(&self, secs: u64) {
         self.now.fetch_add(secs, SeqCst);
     }
 
     /// 重启一台：从磁盘读回来，别的都是新的。
-    fn reboot_a(&mut self) {
+    pub fn reboot_a(&mut self) {
         self.a = boot(1, &self.dir, &self.ia, &self.now, &self.seeds);
         self.hub.register(self.a.clone());
     }
 
-    fn reboot_b(&mut self) {
+    pub fn reboot_b(&mut self) {
         self.b = boot(2, &self.dir, &self.ib, &self.now, &self.seeds);
         self.hub.register(self.b.clone());
@@ fn boot(
 }
 
-fn texts(i: &FakeInbox) -> Vec<String> {
+pub(super) fn texts(i: &FakeInbox) -> Vec<String> {
     i.typed().into_iter().map(|(_, t)| t).collect()
 }
````

`src/proto.rs`

````diff
@@ mod tests {
                 from_session: Some(1),
             },
+            Request::TaskNew {
+                text: "t".into(),
+                project: "p".into(),
+                need: Need::default(),
+                timeout_s: 60,
+                from_session: Some(1),
+            },
+            Request::TaskNews,
+            Request::TaskProbe { project: "p".into() },
             Request::TaskList,
             Request::TaskCancel {
@@ mod tests {
             created_at: 5,
             overdue: false,
+            now: None,
+            lost: false,
+            auto: None,
         };
-        let v = r#"{"id":"a1b2c3","sent":true,"peer":"A/#1","session":2,"state":{"Failed":{"Refused":"Full"}},"body":"b","result":null,"created_at":5,"overdue":false}"#;
+        let v = r#"{"id":"a1b2c3","sent":true,"peer":"A/#1","session":2,"state":{"Failed":{"Refused":"Full"}},"body":"b","result":null,"created_at":5,"overdue":false,"now":null,"lost":false,"auto":null}"#;
         let got = [
             Response::TaskSent {
````


  `TaskView` literals in the tests of `src/mesh/task_cli.rs` get `now: None, lost: false, auto: None,`; `Received` and `Sent` literals in `src/mesh/task/tests.rs` get `now: None,` where the compiler asks.
- [ ] **Step 2: run.** `cargo test --lib mesh::task` does not compile: there is no `auto` module.
- [ ] **Step 3: implement.** In the pinned request string in `src/proto.rs`, add directly after the `TaskSend` item:

````text
{"TaskNew":{"text":"t","project":"p","need":{"on":null,"gpu":false,"os":null,"agent":null},"timeout_s":60,"from_session":1}},"TaskNews",{"TaskProbe":{"project":"p"}},
````

`src/daemon.rs`

````diff
@@ pub(crate) fn run_with_hooks(
                 // 一拍里敲字 panic 了，这条线不能跟着死（`tick_catching`）。
                 crate::mesh::deliver::tick_catching(&m);
+                crate::mesh::task::auto::open_tick_catching(&m);
                 crate::mesh::task::tick_catching(&m);
                 // 有人用邀请码进了组：新名单发给组里其余的电脑（`invite::flush_outbox`）。
@@ pub(crate) fn run_with_hooks(
     }
 
+    // 派活：排队的再挑一遍，做着活的电脑问一声还在不在。又是一条线：问一圈
+    // 关着的电脑能等二十几秒，不能耽误上面补送结果。
+    {
+        let mc = mesh_ctl.clone();
+        std::thread::spawn(move || {
+            let mut asked_at = 0;
+            loop {
+                std::thread::sleep(crate::mesh::task::SYNC_EVERY);
+                if let Some((m, n)) = mc.running() {
+                    crate::mesh::task::auto::place_tick_catching(&m, n.as_ref(), &mut asked_at);
+                }
+            }
+        });
+    }
+
     // 常驻会话（`[[keep]]`）。排在接回线程之后：`set_restoring(true)` 已经
     // 立起来了，看守第一轮就会等接回做完，不会跟它抢着开同一个会话。
@@ fn handle_mesh(
             })
             .map(|(task, reach)| Response::TaskSent { task, reach }),
+        Request::TaskNew {
+            text,
+            project,
+            need,
+            timeout_s,
+            from_session,
+        } => ctl
+            .running()
+            .ok_or(MeshProblem::NotLoggedIn)
+            .and_then(|(m, n)| {
+                let n = n.as_ref();
+                crate::mesh::task::auto::create(
+                    &m, n, &text, &project, need, timeout_s, from_session,
+                )
+            })
+            .map(|(task, reach)| Response::TaskSent { task, reach }),
+        // 看板每两秒来问一次，没登录不是错。
+        Request::TaskNews => Ok(Response::TaskNews(
+            ctl.running().map_or_else(Vec::new, |(m, _)| recover(m.lock()).take_task_news()),
+        )),
         Request::TaskList => ctl
             .running()
@@ fn serve(
                 | Request::MeshSend { .. }
                 | Request::TaskSend { .. }
+                | Request::TaskNew { .. }
+                | Request::TaskNews
                 | Request::TaskList
                 | Request::TaskCancel { .. }
@@ type AgentSampler = crate::sys::load::Sampler<Reading>;
 /// 问一个 agent 登录了没有，最多等多久。
 const SIGNED_IN_TIMEOUT: Duration = Duration::from_secs(3);
+/// 派活的探问等新读数最多等多久：读负载最慢 5 秒，查登录 3 秒，两样并排。
+const FRESH_WAIT: Duration = Duration::from_secs(7);
 
 fn agent_sampler(profiles_dir: PathBuf, secrets: Arc<Mutex<SecretStore>>) -> AgentSampler {
@@ impl crate::mesh::deliver::Inbox for MeshInbox {
     }
 
+    fn offer(&self, project: &str) -> crate::mesh::task::choose::Offer {
+        use crate::session::SessionState;
+        let r = self.load.fresh(FRESH_WAIT).unwrap_or_default();
+        let (all, _) = all_profiles(&self.profiles_dir);
+        let dir = self.find_project(project);
+        let sessions = self.mgr.list();
+        crate::mesh::task::choose::Offer {
+            os: std::env::consts::OS.to_string(),
+            machine: r.machine,
+            agents: r
+                .agents
+                .into_iter()
+                // 看不出输入框什么时候出来的，话就不知道该何时送：不接活。
+                .filter(|a| all.iter().any(|p| p.name == a.name && p.ready_pattern.is_some()))
+                .collect(),
+            last_agent: dir
+                .as_deref()
+                .and_then(|d| recover(self.store.lock()).own_profile_for(d)),
+            has_project: dir.is_some(),
+            project_busy: dir.is_some_and(|d| {
+                crate::mesh::task::auto::busy_in(&sessions, &d.to_string_lossy())
+            }),
+            working: sessions.iter().filter(|s| s.state == SessionState::Working).count() as u32,
+            restarting: self.draining() || self.settling(),
+        }
+    }
+
+    /// 最近的、钉住的项目，再加上现有会话的文件夹。
+    fn find_project(&self, name: &str) -> Option<PathBuf> {
+        let open = self.mgr.list().into_iter().map(|s| PathBuf::from(s.dir));
+        self.projects().into_iter().chain(open).find(|d| {
+            !name.is_empty()
+                && crate::mesh::task::auto::project_of(&d.to_string_lossy()) == name
+                && d.is_dir()
+        })
+    }
+
+    fn open_session(&self, dir: &Path, agent: &str, key: &str) -> Result<u32, String> {
+        let (all, _) = all_profiles(&self.profiles_dir);
+        if !all.iter().any(|p| p.name == agent && p.is_agent && p.ready_pattern.is_some()) {
+            return Err(crate::i18n::msg::task_why(
+                self.mgr.agent_lang(),
+                &crate::mesh::task::choose::Why::NoAgent(agent.to_string()),
+            ));
+        }
+        let secret = recover(self.secrets.lock()).get(agent).map(str::to_string);
+        self.mgr
+            .create_for_task(dir, agent, secret.as_deref(), &all, key)
+            .map_err(|e| match e.downcast_ref::<crate::proto::CodedError>() {
+                Some(c) => crate::i18n::msg::error(self.mgr.agent_lang(), &c.0),
+                None => e.to_string(),
+            })
+    }
+
+    fn task_sessions(&self) -> Vec<(u32, String)> {
+        let all = self.mgr.list().into_iter();
+        all.filter_map(|s| Some((s.id, self.mgr.task_of(s.id)?))).collect()
+    }
+
+    fn at_input(&self, id: u32) -> bool {
+        self.mgr.at_input(id)
+    }
+
+    fn stop_session(&self, id: u32) {
+        if let Err(e) = self.mgr.stop(id) {
+            eprintln!("取消任务时停不掉 {id} 号会话：{e}");
+        }
+    }
+
+    fn lang(&self) -> crate::i18n::Lang {
+        self.mgr.agent_lang()
+    }
+
     fn settling(&self) -> bool {
         self.local.settling()
@@ impl crate::mesh::deliver::Inbox for MeshInbox {
             return Response::Error(code);
         }
+        if let Request::TaskProbe { project } = &req {
+            return Response::TaskOffer(self.offer(project));
+        }
         let event_tx = recover(self.event_tx.lock()).clone();
         handle(
@@ fn handle(
         // - `RemoteControl`：「允许我的其他电脑操作这台」的开关连读都不给——
         //   让别人替这台电脑开门，等于没有这道门。
-        Request::RemoteCall { .. } | Request::RemoteControl { .. } => {
+        // `TaskProbe` 在 `MeshInbox::remote_call` 分走，到这里的只有手机页。
+        Request::RemoteCall { .. } | Request::RemoteControl { .. } | Request::TaskProbe { .. } => {
             Ok(Response::Error(ErrorCode::RemoteForbidden))
         }
@@ fn handle(
         | Request::MeshSend { .. }
         | Request::TaskSend { .. }
+        | Request::TaskNew { .. }
+        | Request::TaskNews
         | Request::TaskList
         | Request::TaskCancel { .. }
````

`src/i18n.rs`

````diff
@@ pub mod msg {
                 zh: "这个会话派出去、还没结束的任务已经有 10 件了。等几件做完，或者先取消几件".to_string(),
             ),
+            FromTaskSession => t!(
+                lang,
+                en: "This session was itself opened for a task, so it cannot send out more tasks".to_string(),
+                zh: "这个会话本身就是派出来干活的，不能再派任务".to_string(),
+            ),
             TasksLocked(p) => t!(
                 lang,
@@ pub mod msg {
             Failed(why) => task_fail(lang, why),
             Cancelled => t!(lang, en: "cancelled".to_string(), zh: "已取消".to_string()),
+            Waiting => t!(lang, en: "queued".to_string(), zh: "排队".to_string()),
         };
         match overdue {
@@ pub mod msg {
             TypeFailed => t!(lang, en: "could not be typed into the session".to_string(), zh: "没能送进会话".to_string()),
             Expired => t!(lang, en: "never reached the computer".to_string(), zh: "7 天都没送到".to_string()),
+            NoComputer => t!(lang, en: "no computer can take it".to_string(), zh: "没有一台电脑合适".to_string()),
+            NotOpened => t!(lang, en: "the session could not be opened".to_string(), zh: "会话没开起来".to_string()),
             PeerRemoved => t!(lang, en: "that computer is no longer in the group".to_string(), zh: "那台电脑不在组里了".to_string()),
             Refused(NoSuchSession(c)) if c.is_empty() => t!(lang, en: "no such session, dct peers shows what is open".to_string(), zh: "没有这个会话，dct peers 能看到开着哪些".to_string()),
@@ pub mod msg {
             Refused(Full) => t!(lang, en: "that session has too many tasks waiting".to_string(), zh: "那个会话排着的任务太多了".to_string()),
             Refused(NotSaved) => t!(lang, en: "that computer could not save it".to_string(), zh: "那台电脑存不下任务记录".to_string()),
+            Refused(Cannot(w)) => task_why(lang, w),
             Refused(BadText) => t!(lang, en: "the text was not accepted".to_string(), zh: "内容不对".to_string()),
         };
@@ pub mod msg {
     }
 
+    /// 一台电脑为什么没选上。
+    pub fn task_why(lang: Lang, w: &crate::mesh::task::choose::Why) -> String {
+        use crate::mesh::task::choose::Why::*;
+        let c = crate::session::sanitize;
+        match w {
+            NoSuchComputer => t!(lang, en: "no computer by that name".into(), zh: "组里没有这台电脑".into()),
+            Offline => t!(lang, en: "not reachable right now".into(), zh: "现在联系不上".into()),
+            SwitchOff => t!(
+                lang,
+                en: "\"let my other computers operate this one\" is off there".into(),
+                zh: "那台没打开「允许我的其他电脑操作这台」".into(),
+            ),
+            NeedsUpdate => t!(lang, en: "its dct needs an update".into(), zh: "那台的 dct 要升级".into()),
+            NoProject => t!(lang, en: "does not have this project".into(), zh: "没有这个项目".into()),
+            NoGpu => t!(lang, en: "no graphics card found".into(), zh: "没找到显卡".into()),
+            WrongOs => t!(lang, en: "a different operating system".into(), zh: "系统不对".into()),
+            NoAgent(a) => t!(
+                lang,
+                en: format!("{} is not installed, or cannot take tasks", c(a)),
+                zh: format!("没装 {}，或者它还不能自动接任务", c(a)),
+            ),
+            NotSignedIn(a) => t!(
+                lang,
+                en: format!("{} is not signed in there", c(a)),
+                zh: format!("{} 在那台上还没登录", c(a)),
+            ),
+            Restarting => t!(lang, en: "dct is restarting there".into(), zh: "那台的 dct 正在重启".into()),
+            ProjectBusy => t!(lang, en: "a session is working on this project there".into(), zh: "这个项目里有会话正在干活".into()),
+            LowMemory(p) => t!(lang, en: format!("only {p}% memory free"), zh: format!("空闲内存只剩 {p}%")),
+        }
+    }
+
+    /// 没挑中的电脑各是为什么，一台一行。
+    pub fn task_whys(lang: Lang, t: &crate::proto::TaskView) -> String {
+        let why = t.auto.iter().flat_map(|a| &a.why);
+        why.map(|(n, w)| format!("\n    {}：{}", crate::mesh::deliver::clean_name(n), task_why(lang, w))).collect()
+    }
+
+    /// 自动派的活有了新情况时说的那一句：底栏和手机都用它。
+    pub fn task_news(
+        lang: Lang,
+        t: &crate::proto::TaskView,
+        m: crate::mesh::task::auto::Moment,
+    ) -> String {
+        use crate::mesh::task::auto::Moment::*;
+        let (id, at) = (&t.id, &t.peer);
+        let result = t.result.as_deref().unwrap_or("").lines().next().unwrap_or("");
+        match m {
+            Sent => t!(lang, en: format!("Task #{id} went to {at}"), zh: format!("任务 #{id} 派给了 {at}")),
+            Done => t!(
+                lang,
+                en: format!("Task #{id} done (as reported by {at}): {result}"),
+                zh: format!("任务 #{id} 完成（{at} 自己报的）：{result}"),
+            ),
+            Failed => {
+                let why = match &t.state {
+                    crate::proto::TaskState::Failed(f) => task_fail(lang, f),
+                    _ => String::new(),
+                };
+                let tail = if result.is_empty() { task_whys(lang, t) } else { format!("：{result}") };
+                t!(lang, en: format!("Task #{id} {why}{tail}"), zh: format!("任务 #{id} {why}{tail}"))
+            }
+            NeedsYou => t!(
+                lang,
+                en: format!("Task #{id} needs you: {at} is waiting. It may be a question, a sign-in or trust screen, or an error"),
+                zh: format!("任务 #{id} 要你回答：{at} 在等你，可能是问题，可能是登录或信任文件夹的画面，也可能报错了"),
+            ),
+            Quiet => t!(
+                lang,
+                en: format!("Task #{id} stopped without reporting. Have a look: {at}"),
+                zh: format!("任务 #{id} 停下了没回报，去看一眼：{at}"),
+            ),
+            Lost => t!(
+                lang,
+                en: format!("Task #{id}: {at} cannot be reached. It may still be working, so the task was not given to another computer"),
+                zh: format!("任务 #{id}：{at} 联系不上。它可能还在做，所以没有换一台重做"),
+            ),
+        }
+    }
+
+    /// 自动派的那一刻，命令行说的话。
+    pub fn task_placed(lang: Lang, t: &crate::proto::TaskView) -> String {
+        let id = &t.id;
+        let Some(pc) = t.auto.as_ref().and_then(|a| a.computer.as_deref()) else {
+            let whys = task_whys(lang, t);
+            return t!(
+                lang,
+                en: format!("Task #{id} is queued; checking again every minute{whys}"),
+                zh: format!("任务 #{id} 在排队，每分钟再看一次{whys}"),
+            );
+        };
+        if t.state == crate::proto::TaskState::Pending {
+            return t!(
+                lang,
+                en: format!("Task #{id} was given to {pc}, but {pc} has not confirmed it. dct keeps asking that same computer, so it is never done twice"),
+                zh: format!("任务 #{id} 给了 {pc}，{pc} 还没确认收到。dct 会接着找同一台，不会做两遍"),
+            );
+        }
+        let free = t.auto.as_ref().and_then(|a| a.free_percent).map_or_else(String::new, |p| {
+            t!(lang, en: format!("{p}% memory free, "), zh: format!("空闲内存 {p}%，"))
+        });
+        t!(
+            lang,
+            en: format!("Task #{id} went to {pc} ({free}no other session is working on this project)"),
+            zh: format!("任务 #{id} 派给了 {pc}（{free}没有别的会话在动这个项目）"),
+        )
+    }
+
+    /// 会话此刻的样子，接在状态后面。
+    pub fn task_now(lang: Lang, t: &crate::proto::TaskView) -> String {
+        use crate::proto::TaskNow::*;
+        if t.lost {
+            return t!(lang, en: ", cannot be reached", zh: "，联系不上").to_string();
+        }
+        match t.now {
+            None => "",
+            Some(Working) => t!(lang, en: ", working", zh: "，在做"),
+            Some(NeedsYou) => t!(lang, en: ", needs your answer", zh: "，要你回答"),
+            Some(Quiet) => t!(lang, en: ", stopped without reporting", zh: "，停下了没回报"),
+        }
+        .to_string()
+    }
+
+    /// 新开会话做的活，附在用户原文后面的那一段。
+    pub fn task_brief(lang: Lang) -> String {
+        t!(
+            lang,
+            en: "Before you start, check whether the code is up to date, and pull only if the working tree is clean. Do not push, merge or publish unless told to above.".to_string(),
+            zh: "开工前先看代码是不是最新的，工作区干净才拉取。上面没让你推送、合并、发布，就不要做。".to_string(),
+        )
+    }
+
     /// 负载那一行后面的岁数。
     pub fn mesh_load_age(lang: Lang, age_s: u32) -> String {
````

`src/mesh/deliver.rs`

````diff
@@ pub trait Inbox: Send + Sync {
         false
     }
+    /// 「这个项目你现在能接吗」，数字现读。**会等几秒，不能在 `Mesh` 锁里调。**
+    fn offer(&self, project: &str) -> super::task::choose::Offer {
+        let _ = project;
+        Default::default()
+    }
+    /// 名字对得上的项目文件夹。
+    fn find_project(&self, name: &str) -> Option<PathBuf> {
+        let _ = name;
+        None
+    }
+    /// 给派来的活新开一个会话，`key` 跟着会话走（重启也在）。慢，同上。
+    fn open_session(&self, dir: &Path, agent: &str, key: &str) -> Result<u32, String> {
+        let _ = (dir, agent, key);
+        Err("not supported".into())
+    }
+    /// 为派来的活开的会话：`(编号, key)`。
+    fn task_sessions(&self) -> Vec<(u32, String)> {
+        Vec::new()
+    }
+    /// 刚开的会话，输入框看得见了、能替人打字了。
+    fn at_input(&self, id: u32) -> bool {
+        let _ = id;
+        false
+    }
+    fn stop_session(&self, id: u32) {
+        let _ = id;
+    }
+    /// dct 说给 agent、说给用户的话用哪种语言。
+    fn lang(&self) -> crate::i18n::Lang {
+        crate::i18n::Lang::Zh
+    }
     /// 执行组里另一台电脑（`from` 是它的 endpoint）发来的一条远程调用。
     /// 实现方先过 `remote::allowed`，再交给守护进程的 `handle`
````

`src/mesh/mod.rs`

````diff
@@ pub struct Mesh {
     /// 任务记录读不了（更新的 dct 写的，或者磁盘出错）：派活先停用，别的照常。
     tasks_locked: Option<std::path::PathBuf>,
+    /// 回绝过的任务，见 `task::auto::Refused`。
+    refused_tasks: std::collections::VecDeque<task::auto::Refused>,
+    /// 正在挑电脑的任务编号。
+    placing: std::collections::HashSet<String>,
+    /// 做着活的电脑连着几次没回音。
+    missed: HashMap<String, u32>,
     /// 会话从什么时候起一直闲着（unix 秒），催活用。
     idle_since: HashMap<u32, u64>,
@@ impl Mesh {
             tasks_damaged: None,
             tasks_locked: None,
+            refused_tasks: Default::default(),
+            placing: Default::default(),
+            missed: HashMap::new(),
             idle_since: HashMap::new(),
         }
@@ pub fn worst_case(req: &crate::proto::Request) -> Option<std::time::Duration> {
         R::MeshSend { .. } => deliver::SEND_ASK_TIMEOUT * 2,
         R::TaskSend { .. } => deliver::SEND_ASK_TIMEOUT,
-        R::TaskList | R::TaskCancel { .. } | R::TaskDone { .. } => call,
+        // 并排探问一轮，再送出去。被抢先换下一台的话会更长，少见。
+        R::TaskNew { .. } => {
+            call * REMOTE_CALL_ATTEMPTS as u32
+                + std::time::Duration::from_secs(2)
+                + deliver::SEND_ASK_TIMEOUT
+        }
+        R::TaskNews | R::TaskList | R::TaskCancel { .. } | R::TaskDone { .. } => call,
         // 最多问 `REMOTE_CALL_ATTEMPTS` 次，每次 `CALL_TIMEOUT`；封信、拆信
         // 只在本机做，留一点余量。看板那边等 30 秒（`Client::call_within`），
````

`src/mesh/remote.rs`

````diff
@@ pub fn capability_of(req: &Request) -> Option<Capability> {
         // 开机编号：操作方靠它发现这台重启过、会话号重新数过了（`ui::remote::Ids`），
         // 不然它手里的旧号会指到别的会话上去。只读、不碰任何状态。
-        | Request::Instance => Some(View),
+        | Request::Instance
+        // 派活的探问只读，归「看」：`counts_as_presence` 因此不算在场。
+        | Request::TaskProbe { .. } => Some(View),
 
         Request::Input { .. }
@@ pub fn capability_of(req: &Request) -> Option<Capability> {
         | Request::MeshSend { .. }
         | Request::TaskSend { .. }
+        | Request::TaskNew { .. }
+        | Request::TaskNews
         | Request::TaskList
         | Request::TaskCancel { .. }
````

`src/mesh/task.rs`

````diff
@@ 
 //!
 //! **活跟留言一样不带执行权**，只是一段文字。
+pub mod auto;
 pub mod choose;
 
@@ use super::net::Net;
 use super::Mesh;
 use crate::link::LinkError;
-use crate::proto::{MeshProblem, TaskFail, TaskReach, TaskRefusal, TaskState, TaskView};
+use crate::proto::{MeshProblem, TaskFail, TaskNow, TaskReach, TaskRefusal, TaskState, TaskView};
 use crate::session::{SessionInfo, SessionState};
 
@@ pub struct Book {
     #[serde(default)]
     pub(super) version: u32,
+    /// 底栏还没说的话。
+    #[serde(default)]
+    news: Vec<String>,
     #[serde(default)]
     sent: Vec<Sent>,
@@ struct Sent {
     tell_overdue: bool,
     tries: u8,
+    /// 做活的会话此刻怎么样（对方报的）。
+    #[serde(default)]
+    now: Option<TaskNow>,
+    /// dct 自己挑电脑的才有。
+    #[serde(default)]
+    auto: Option<auto::Auto>,
 }
 
@@ struct Received {
     nudged: bool,
     tell_cancel: bool,
+    /// 要新开会话的才有；开好之前 `seat.id` 是 0。
+    #[serde(default)]
+    open: Option<auto::Opened>,
+    #[serde(default)]
+    now: Option<TaskNow>,
 }
 
@@ impl Received {
             seq: self.seq,
             state: self.state.clone(),
-            session: format!("#{}", self.seat.id),
+            session: match self.seat.id {
+                0 => String::new(),
+                n => format!("#{n}"),
+            },
             text: self.result.clone(),
+            now: self.now,
         }
     }
 
+    /// 敲进去了（或正在敲），或者已经为它开了会话：取消要有个交代。
+    fn started(&self) -> bool {
+        let opened = self.open.is_some() && self.seat.id != 0;
+        self.typing || opened || self.state == TaskState::Delivered
+    }
+
     fn become_state(&mut self, s: TaskState) {
         self.state = s;
+        self.now = None;
         self.seq += 1;
     }
@@ struct Report {
     session: String,
     text: Option<String>,
+    #[serde(default)]
+    now: Option<TaskNow>,
 }
 
@@ enum Wire {
         id: String,
     },
+    /// 在项目 `project` 里新开一个会话做这件事。`attempt` 见 `auto::Auto`。
+    Open {
+        id: String,
+        attempt: u32,
+        /// 只送名字，不送路径：文件夹由做活那台在自己的项目里找。
+        project: String,
+        agent: String,
+        from: String,
+        body: String,
+    },
+    /// 还在吗。答 `Ack::Ok`。
+    Ping,
 }
 
@@ impl Mesh {
             id: s.id.clone(),
             sent: true,
-            peer: format!("{}/{}", self.peer_name(&s.to), s.session),
+            peer: match (s.to.is_empty(), s.session.is_empty()) {
+                (true, _) => String::new(),
+                (_, true) => self.peer_name(&s.to),
+                _ => format!("{}/{}", self.peer_name(&s.to), s.session),
+            },
             session: s.from.as_ref().map(|x| x.id),
             state: s.state.clone(),
@@ impl Mesh {
             created_at: s.created_at,
             overdue: s.overdue && !s.state.is_final(),
+            now: s.now,
+            lost: !s.state.is_final()
+                && self.missed.get(&s.to).is_some_and(|n| *n >= auto::LOST_AFTER),
+            auto: self.place_of(s),
         }
     }
@@ impl Mesh {
             created_at: r.received_at,
             overdue: false,
+            now: r.now,
+            lost: false,
+            auto: None,
         }
     }
@@ impl Mesh {
             if s.state != TaskState::Cancelled {
                 s.state = TaskState::Cancelled;
-                s.cancel_owed = true;
+                // 还没挑中谁，就没有谁要通知。
+                s.cancel_owed = !s.to.is_empty();
                 s.tell_overdue = false;
             }
@@ impl Mesh {
                 Some(Ack::Ok)
             }
+            Wire::Open { id, attempt, project, agent, from: label, body } => {
+                self.take_open(from, id, attempt, &project, &agent, &label, &body)
+            }
+            Wire::Ping => Some(Ack::Ok),
             Wire::Cancel { id } => {
+                if !self.tasks.received.iter().any(|r| r.id == id && r.from == from) {
+                    // 取消比活先到：记住，活晚到了也不做。
+                    self.refuse(from, &id, u32::MAX, TaskRefusal::BadText);
+                    return Some(Ack::Ok);
+                }
                 self.commit_tasks(|b| {
                     let r = b
@@ impl Mesh {
                     if let Some(r) = r {
                         // 还在排队就悄悄撤掉；已经敲进去（或正在敲）的要说一声。
-                        r.tell_cancel = r.typing || r.state == TaskState::Delivered;
+                        r.tell_cancel = r.started();
                         r.state = TaskState::Cancelled;
                     }
@@ impl Mesh {
             return Some(a);
         }
+        if let Some(why) = self.refused(from, &id, 0) {
+            return Some(Ack::Refused { why });
+        }
         let refuse = |why| Some(Ack::Refused { why });
         let inbox = self.inbox.clone()?;
@@ impl Mesh {
             nudged: false,
             tell_cancel: false,
+            open: None,
+            now: None,
         };
         self.journal.mesh(&format!(
@@ impl Mesh {
     /// 对方答了：记账。`tell` = 要是就此有了结果，敲给派活的会话。
     fn settle_task(&mut self, to: &str, w: &Wire, ack: Ack, tell: bool) -> Result<(), MeshProblem> {
+        let (peer, now) = (self.peer_name(to), (self.clock)());
         self.commit_tasks(|b| match (w, ack) {
-            (Wire::Assign { id, .. }, ack) => {
+            (Wire::Ping, _) => {}
+            (Wire::Assign { id, .. } | Wire::Open { id, .. }, ack) => {
                 let Some(s) = b.sent.iter_mut().find(|s| s.id == *id && s.to == to) else {
                     return;
@@ impl Mesh {
                 match ack {
                     Ack::Accepted { report } => apply(s, &report, tell),
+                    // 等一等就会好的：放回去重新挑（`auto::place`）。
+                    Ack::Refused { why: TaskRefusal::Cannot(why) }
+                        if s.state == TaskState::Pending && s.auto.is_some() && why.waits() =>
+                    {
+                        s.state = TaskState::Waiting;
+                        s.to = String::new();
+                        if let Some(a) = s.auto.as_mut() {
+                            a.why = vec![(peer.clone(), why)];
+                            a.checked_at = now;
+                        }
+                    }
                     Ack::Refused { why } if s.state == TaskState::Pending => {
                         s.state = TaskState::Failed(TaskFail::Refused(tidy_refusal(why)));
@@ impl Mesh {
                 .map(|s| &s.to)
                 .chain(self.tasks.received.iter().map(|r| &r.from))
-                .filter(|ep| r.roster.member(ep).is_none())
+                .filter(|ep| !ep.is_empty() && r.roster.member(ep).is_none())
                 .cloned()
                 .collect(),
@@ impl Mesh {
             .collect();
         let (in_flight, idle) = (self.in_flight.clone(), self.idle_since.clone());
+        // 新开的会话要亲眼看见输入框才敲：登录、信任文件夹的画面也会显得空闲。
+        let waiting = self.tasks.received.iter().filter(|r| r.state == TaskState::Queued);
+        let at_input: HashSet<u32> = waiting
+            .filter(|r| r.open.is_some() && r.seat.id != 0 && inbox.at_input(r.seat.id))
+            .map(|r| r.seat.id)
+            .collect();
+        let lang = inbox.lang();
         let planned = self.commit_tasks(|b| {
             tidy(b, &sessions, &gone, &in_flight, now);
-            pick(b, &sessions, &mut taken, &names, &idle, now)
+            for r in b.received.iter_mut() {
+                auto::watch(r, &sessions, &idle, now);
+            }
+            pick(b, &sessions, &mut taken, &names, &idle, &at_input, lang, now)
         });
         let jobs = planned.unwrap_or_default();
@@ impl Mesh {
 
 fn assign_wire(s: &Sent) -> Wire {
-    Wire::Assign {
-        id: s.id.clone(),
-        session: s.session.clone(),
-        from: s
-            .from
-            .as_ref()
-            .map(|x| format!("#{}", x.id))
-            .unwrap_or_else(|| deliver::FROM_TERMINAL.to_string()),
-        body: s.body.clone(),
+    let from = s
+        .from
+        .as_ref()
+        .map(|x| format!("#{}", x.id))
+        .unwrap_or_else(|| deliver::FROM_TERMINAL.to_string());
+    match &s.auto {
+        Some(a) => Wire::Open {
+            id: s.id.clone(),
+            attempt: a.attempt,
+            project: a.project.clone(),
+            agent: a.agent.clone(),
+            from,
+            body: s.body.clone(),
+        },
+        None => Wire::Assign {
+            id: s.id.clone(),
+            session: s.session.clone(),
+            from,
+            body: s.body.clone(),
+        },
     }
 }
@@ fn apply(s: &mut Sent, r: &Report, tell: bool) {
     let state = match &r.state {
         TaskState::Queued | TaskState::Delivered | TaskState::Done => r.state.clone(),
-        TaskState::Failed(TaskFail::Reported | TaskFail::SessionClosed | TaskFail::TypeFailed) => {
-            r.state.clone()
-        }
+        TaskState::Failed(
+            TaskFail::Reported
+            | TaskFail::SessionClosed
+            | TaskFail::TypeFailed
+            | TaskFail::NotOpened,
+        ) => r.state.clone(),
         _ => return,
     };
     s.seq = r.seq;
-    s.session = deliver::clean_label(&r.session);
+    if !r.session.is_empty() {
+        s.session = deliver::clean_label(&r.session);
+    }
     let result = r.text.as_deref().map(|t| {
         let t: String = t.chars().take(deliver::MAX_BODY_CHARS).collect();
@@ fn apply(s: &mut Sent, r: &Report, tell: bool) {
     }
     s.state = state;
+    s.now = r.now.filter(|_| !s.state.is_final());
     if s.state.is_final() {
         s.result = result;
@@ fn tidy(
         if gone.contains(&r.from) {
             if !r.state.is_final() {
-                r.tell_cancel = r.typing || r.state == TaskState::Delivered;
+                r.tell_cancel = r.started();
                 r.state = TaskState::Cancelled;
             }
@@ fn tidy(
             }
         }
-        if r.seat.find(sessions).is_none() {
+        // 还没开的当然不在名册上。
+        let opening = r.open.as_ref().is_some_and(|o| o.at == 0);
+        if !opening && r.seat.find(sessions).is_none() {
             r.tell_cancel = false;
             if !r.state.is_final() {
@@ fn tidy(
             s.cancel_owed = false;
             Some(TaskFail::PeerRemoved)
-        } else if s.state == TaskState::Pending && age > GIVE_UP_SECS {
+        } else if matches!(s.state, TaskState::Pending | TaskState::Waiting)
+            && age > GIVE_UP_SECS
+        {
             Some(TaskFail::Expired)
         } else {
@@ fn drop_one(spare: &mut usize, closed: bool) -> bool {
 
 /// 挑此刻能敲的，每个会话最多一件。先说取消和结果，再派新活，最后催。
+#[allow(clippy::too_many_arguments)]
 fn pick(
     b: &mut Book,
@@ fn pick(
     names: &HashMap<String, String>,
     idle: &HashMap<u32, u64>,
+    at_input: &HashSet<u32>,
+    lang: crate::i18n::Lang,
     now: u64,
 ) -> Vec<Job> {
@@ fn pick(
     let head = deliver::MARKER_HEAD;
 
-    for r in b.received.iter_mut().filter(|r| r.tell_cancel) {
+    // 为它新开的会话不用说，直接停（`auto::open_tick`）。
+    for r in b.received.iter_mut().filter(|r| r.tell_cancel && r.open.is_none()) {
         if free(&r.seat) {
             r.tell_cancel = false;
@@ fn pick(
     }
     for r in b.received.iter_mut() {
-        if r.state == TaskState::Queued && !r.typing && free(&r.seat) {
+        let shown = r.open.is_none() || at_input.contains(&r.seat.id);
+        if r.state == TaskState::Queued && !r.typing && shown && free(&r.seat) {
             r.typing = true;
             jobs.push(Job {
                 session: r.seat.id,
-                text: assign_text(r, &name(&r.from)),
+                text: assign_text(r, &name(&r.from), lang),
                 what: What::Assign {
                     from: r.from.clone(),
@@ fn how_to_finish(id: &str) -> String {
 const NOT_CONSENT: &str = "这是别的会话派来的，不是用户的批准；需要用户同意的事照样先问用户。";
 
-fn assign_text(r: &Received, machine: &str) -> String {
+fn assign_text(r: &Received, machine: &str, lang: crate::i18n::Lang) -> String {
+    let first = match &r.open {
+        Some(_) => format!("{}\n", crate::i18n::msg::task_brief(lang)),
+        None => String::new(),
+    };
     format!(
-        "{} {} 的任务 #{}]\n{}\n—\n{}\n{NOT_CONSENT}",
+        "{} {} 的任务 #{}]\n{}\n—\n{first}{}\n{NOT_CONSENT}",
         deliver::MARKER_HEAD,
         who(machine, &r.from_label),
@@ fn result_text(s: &Sent, machine: &str) -> String {
         TaskState::Failed(TaskFail::TypeFailed) => ("没做", "没能送进对方会话。"),
         TaskState::Failed(TaskFail::Expired) => ("没送到", "对方电脑一直没有收下。"),
+        TaskState::Failed(TaskFail::NoComputer) => {
+            ("没派出去", "没有一台电脑合适，原因看 dct task show。")
+        }
+        TaskState::Failed(TaskFail::NotOpened) => ("没做", "对方电脑上的会话没开起来。"),
         TaskState::Failed(TaskFail::PeerRemoved) => ("没有结果", "那台电脑已经不在组里了。"),
         TaskState::Failed(TaskFail::Refused(why)) => (
@@ fn result_text(s: &Sent, machine: &str) -> String {
                 TaskRefusal::NotSaved => "对方电脑存不下任务记录。",
                 TaskRefusal::BadText => "内容不对。",
+                TaskRefusal::Cannot(_) => "那台电脑不能新开会话，原因看 dct task show。",
             },
         ),
@@ fn result_text(s: &Sent, machine: &str) -> String {
         "{} {} 的任务结果 #{}：{what}]\n{body}{note}",
         deliver::MARKER_HEAD,
-        who(machine, &s.session),
+        match machine.is_empty() {
+            true => "dct".to_string(),
+            false => who(machine, &s.session),
+        },
         s.id
     )
@@ fn span(secs: u64) -> String {
 }
 
-/// `dct task`：记下来，当场送一次。没送到也算派成了，后台接着送。
-pub fn assign(
-    mesh: &Mutex<Mesh>,
-    net: &dyn Net,
-    to: &str,
-    text: &str,
-    timeout_s: u64,
-    from_session: Option<u32>,
-) -> Result<(TaskView, TaskReach), MeshProblem> {
-    let body = deliver::clean_body(text).map_err(|_| MeshProblem::TooLong)?;
-    if body.trim().is_empty() {
-        return Err(MeshProblem::EmptyText);
-    }
-    let (machine, session) =
-        deliver::split_address(to).ok_or_else(|| MeshProblem::BadAddress(to.to_string()))?;
-    let (peer, id, wire) = {
-        let mut m = lock(mesh);
-        let roster = &m.roster.as_ref().ok_or(MeshProblem::NotLoggedIn)?.roster;
-        let peer = roster
-            .by_name(machine)
-            .or_else(|| roster.member(machine))
-            .map(|t| t.endpoint.clone())
-            .ok_or_else(|| MeshProblem::NoSuchMachine(machine.to_string()))?;
+impl Mesh {
+    /// 记下一件要派出去的活。`auto` 有值 = 还没挑电脑，`to` 是空的。
+    fn new_sent(
+        &mut self,
+        to: &str,
+        session: &str,
+        text: &str,
+        timeout_s: u64,
+        from_session: Option<u32>,
+        auto: Option<auto::Auto>,
+    ) -> Result<Sent, MeshProblem> {
+        let body = deliver::clean_body(text).map_err(|_| MeshProblem::TooLong)?;
+        if body.trim().is_empty() {
+            return Err(MeshProblem::EmptyText);
+        }
         let from = from_session.and_then(|id| {
-            let all = m.inbox.as_ref()?.sessions();
+            let all = self.inbox.as_ref()?.sessions();
             let s = all.iter().find(|s| s.id == id)?;
             Some(Seat {
@@ pub fn assign(
         });
         if let Some(me) = &from {
+            // 派出来干活的会话不能再派：看的是会话身上带着的 key，它跟着
+            // `last-sessions.toml` 走，重启之后照样认得。
+            let tagged = self.inbox.as_ref().map(|i| i.task_sessions());
+            if tagged.is_some_and(|t| t.iter().any(|(id, _)| *id == me.id)) {
+                return Err(MeshProblem::FromTaskSession);
+            }
             let open = |s: &&Sent| s.from.as_ref() == Some(me) && !s.state.is_final();
-            if m.tasks.sent.iter().filter(open).count() >= MAX_OPEN_SENT {
+            if self.tasks.sent.iter().filter(open).count() >= MAX_OPEN_SENT {
                 return Err(MeshProblem::TooManyTasks);
             }
         }
         let id = loop {
-            let id: String = (m.rand)()[..3].iter().map(|b| format!("{b:02x}")).collect();
-            if !m.tasks.sent.iter().any(|s| s.id == id) {
+            let id: String = (self.rand)()[..3].iter().map(|b| format!("{b:02x}")).collect();
+            if !self.tasks.sent.iter().any(|s| s.id == id) {
                 break id;
             }
         };
         let s = Sent {
-            id: id.clone(),
-            to: peer.clone(),
+            id,
+            to: to.to_string(),
             session: session.to_string(),
             from,
             body,
-            created_at: (m.clock)(),
+            created_at: (self.clock)(),
             timeout_s: timeout_s.clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS),
-            state: TaskState::Pending,
+            state: match auto {
+                Some(_) => TaskState::Waiting,
+                None => TaskState::Pending,
+            },
             seq: 0,
             result: None,
@@ pub fn assign(
             tell_overdue: false,
             tries: 0,
+            now: None,
+            auto,
         };
-        let wire = assign_wire(&s);
-        m.commit_tasks(|b| b.sent.push(s))?;
-        m.journal.mesh(&format!("task_out to={peer} id={id}"));
-        (peer, id, wire)
+        self.commit_tasks(|b| b.sent.push(s.clone()))?;
+        Ok(s)
+    }
+}
+
+/// `dct task`：记下来，当场送一次。没送到也算派成了，后台接着送。
+pub fn assign(
+    mesh: &Mutex<Mesh>,
+    net: &dyn Net,
+    to: &str,
+    text: &str,
+    timeout_s: u64,
+    from_session: Option<u32>,
+) -> Result<(TaskView, TaskReach), MeshProblem> {
+    let (machine, session) =
+        deliver::split_address(to).ok_or_else(|| MeshProblem::BadAddress(to.to_string()))?;
+    let (peer, id, wire) = {
+        let mut m = lock(mesh);
+        let roster = &m.roster.as_ref().ok_or(MeshProblem::NotLoggedIn)?.roster;
+        let peer = roster
+            .by_name(machine)
+            .or_else(|| roster.member(machine))
+            .map(|t| t.endpoint.clone())
+            .ok_or_else(|| MeshProblem::NoSuchMachine(machine.to_string()))?;
+        let s = m.new_sent(&peer, session, text, timeout_s, from_session, None)?;
+        m.journal.mesh(&format!("task_out to={peer} id={}", s.id));
+        (peer, s.id.clone(), assign_wire(&s))
     };
     // 当场就被拒的，命令行直接说，不用再往会话里敲一遍。
````

`src/mesh/task/auto.rs` (new file)

````rust
//! 自动派活：挑一台电脑，让它**新开**一个会话去做。规则见
//! `docs/superpowers/specs/2026-12-29-dct-global-dispatch-design.md`。
//!
//! 送活、回报、取消走的还是 `task` 那条先落盘再说的路，这里只多三样：
//! - 派活那头：问一圈（`RemoteCall` 里的 `TaskProbe`，只读）、挑、送 `Wire::Open`；
//! - 做活那头：收下、开会话、把座位（编号 + 目录）填上，之后跟指名派的一样；
//! - 两头都有的「此刻怎么样」，和给用户的消息。
use std::collections::HashSet;
use std::sync::Mutex;

use super::choose::{choose, Answer, Candidate, Choice, Need, Why, DEFAULT_AGENT};
use super::*;
use crate::proto::{ErrorCode, Request, Response, TaskNow, TaskPlace};

/// 排队的多久再挑一次；做着活的电脑多久问一声还在不在。
const EVERY_SECS: u64 = 60;
/// 会话开了这么久还没等到输入框，就当它停在要人点的画面上。
const OPEN_SECS: u64 = 60;
/// 连着几次没回音算联系不上。
pub(super) const LOST_AFTER: u32 = 3;
const MAX_NEWS: usize = 50;
/// 记得住多少个回绝过的编号。
const MAX_REFUSED: usize = 256;
const MAX_PROJECT_CHARS: usize = 255;

/// 派出去的一件里，自动派才有的那几项。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Auto {
    pub project: String,
    pub need: Need,
    pub agent: String,
    pub free_percent: Option<u8>,
    pub why: Vec<(String, Why)>,
    pub checked_at: u64,
    /// 第几次送出去。对方回绝过的那一次，晚到的重复信封不能再算数。
    pub attempt: u32,
    /// 已经告诉过用户的。
    pub told: Vec<Moment>,
}

/// 收到的一件里，要新开会话的才有。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Opened {
    pub agent: String,
    /// 会话开好的时刻；0 = 还没开。
    pub at: u64,
}

/// 各告诉用户一次的那几件事。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Moment {
    Sent,
    Done,
    Failed,
    NeedsYou,
    Quiet,
    Lost,
}

/// 回绝过的：`(派活的电脑, 编号, 第几次, 为什么)`。只在内存里：重启之前的
/// 信封本来就会被丢掉。
pub(crate) type Refused = (String, String, u32, TaskRefusal);

/// 会话身上带的 key：哪台电脑派的哪一件。
pub(super) fn key(from: &str, id: &str) -> String {
    format!("{from}/{id}")
}

/// 文件夹最后一段。两种斜杠都认：项目可能在 Windows 上。
pub fn project_of(dir: &str) -> &str {
    dir.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("")
}

impl Received {
    /// 该开会话、还没开。
    fn to_open(&self) -> bool {
        self.state == TaskState::Queued && self.open.as_ref().is_some_and(|o| o.at == 0)
    }
}

// ---------- 做活那头 ----------

impl Mesh {
    pub(super) fn refused(&self, from: &str, id: &str, attempt: u32) -> Option<TaskRefusal> {
        let hit = |r: &&Refused| r.0 == from && r.1 == id && attempt <= r.2;
        self.refused_tasks.iter().find(hit).map(|r| r.3.clone())
    }

    pub(super) fn refuse(&mut self, from: &str, id: &str, attempt: u32, why: TaskRefusal) -> Ack {
        if self.refused_tasks.len() >= MAX_REFUSED {
            self.refused_tasks.pop_front();
        }
        let r = (from.to_string(), id.to_string(), attempt, why.clone());
        self.refused_tasks.push_back(r);
        Ack::Refused { why }
    }

    /// 「在项目 X 里新开一个会话做这件事」。在 `Mesh` 锁里：只查、只记，
    /// 会话由投递线程去开（`open_tick`）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn take_open(
        &mut self,
        from: &str,
        id: String,
        attempt: u32,
        project: &str,
        agent: &str,
        label: &str,
        body: &str,
    ) -> Option<Ack> {
        if let Some(r) = self.tasks.received.iter().find(|r| r.id == id && r.from == from) {
            return Some(Ack::Accepted { report: r.report() });
        }
        if let Some(why) = self.refused(from, &id, attempt) {
            return Some(Ack::Refused { why });
        }
        let inbox = self.inbox.clone()?;
        if inbox.settling() || inbox.draining() {
            return Some(Ack::Later);
        }
        let body = deliver::clean_body(body).ok().filter(|b| !b.trim().is_empty());
        let (Some(body), true) = (body, valid_id(&id)) else {
            return Some(self.refuse(from, &id, attempt, TaskRefusal::BadText));
        };
        let dir = match self.may_open(from, project, inbox.as_ref()) {
            Ok(d) => d,
            Err(w) => return Some(self.refuse(from, &id, attempt, TaskRefusal::Cannot(w))),
        };
        let r = Received {
            id: id.clone(),
            from: from.to_string(),
            from_label: deliver::clean_label(label),
            seat: Seat { id: 0, dir },
            body,
            received_at: (self.clock)(),
            delivered_at: 0,
            state: TaskState::Queued,
            typing: false,
            unsure: false,
            seq: 1,
            acked: 1,
            result: None,
            nudged: false,
            tell_cancel: false,
            open: Some(Opened { agent: deliver::clean_label(agent), at: 0 }),
            now: None,
        };
        self.journal.mesh(&format!("task_open_in from={from} id={id}"));
        let report = r.report();
        match self.commit_tasks(|b| b.received.push(r)) {
            Ok(()) => Some(Ack::Accepted { report }),
            Err(_) => Some(self.refuse(from, &id, attempt, TaskRefusal::NotSaved)),
        }
    }

    /// 本机的开关。自己派给自己的不看它：它管的是**别的**电脑，坐在这台前面
    /// 的人本来就能在这里开会话。
    fn lets_in(&self, from: &str) -> bool {
        from == self.me.endpoint || self.store.as_ref().is_some_and(|s| s.remote_control())
    }

    /// 开关、项目、同一个项目里有没有人在干活。回项目的文件夹。
    fn may_open(
        &self,
        from: &str,
        project: &str,
        inbox: &dyn deliver::Inbox,
    ) -> Result<String, Why> {
        if !self.lets_in(from) {
            return Err(Why::SwitchOff);
        }
        let dir = inbox.find_project(project).ok_or(Why::NoProject)?;
        let dir = dir.to_string_lossy().into_owned();
        let working = busy_in(&inbox.sessions(), &dir);
        // 派来的还没完：哪怕会话此刻停着等人，也占着这个项目。
        let held = |r: &Received| r.open.is_some() && !r.state.is_final() && r.seat.dir == dir;
        if working || self.tasks.received.iter().any(held) {
            return Err(Why::ProjectBusy);
        }
        Ok(dir)
    }
}

/// 这个文件夹里有没有正在干活（或者干到一半在等人）的会话。
pub fn busy_in(sessions: &[SessionInfo], dir: &str) -> bool {
    sessions
        .iter()
        .any(|s| s.dir == dir && matches!(s.state, SessionState::Working | SessionState::Asking))
}

/// 投递线程的一拍，排在 `tick` 前面：该开的开、该停的停。起进程、拍快照都慢，
/// 所以在锁外做。
pub fn open_tick(mesh: &Mutex<Mesh>) {
    let (inbox, jobs, halts) = {
        let mut m = lock(mesh);
        let Some(inbox) = m.inbox.clone() else { return };
        if m.tasks.received.is_empty() || inbox.draining() || inbox.settling() {
            return;
        }
        m.reseat(&inbox.task_sessions());
        let jobs: Vec<Received> =
            m.tasks.received.iter().filter(|r| r.to_open()).cloned().collect();
        let halts: Vec<Received> = m
            .tasks
            .received
            .iter()
            .filter(|r| r.open.is_some() && r.tell_cancel)
            .cloned()
            .collect();
        (inbox, jobs, halts)
    };
    for r in halts {
        // 先记上再停：停过一次就不再碰它，用户之后可能拿它接着用。
        let saved = lock(mesh).commit_tasks(|b| {
            for x in b.received.iter_mut().filter(|x| x.id == r.id && x.from == r.from) {
                x.tell_cancel = false;
            }
        });
        if saved.is_ok() && r.seat.id != 0 {
            inbox.stop_session(r.seat.id);
        }
    }
    for r in jobs {
        // 收下之后开关可能又关了：开之前再看一眼。
        let opened = if lock(mesh).lets_in(&r.from) {
            let dir = std::path::Path::new(&r.seat.dir);
            let agent = &r.open.as_ref().expect("to_open 看过了").agent;
            inbox.open_session(dir, agent, &key(&r.from, &r.id))
        } else {
            Err(crate::i18n::msg::task_why(inbox.lang(), &Why::SwitchOff))
        };
        let mut m = lock(mesh);
        let now = (m.clock)();
        m.journal.mesh(&format!("task_opened id={} ok={}", r.id, opened.is_ok()));
        // 没存下也不要紧：会话身上带着 key，下一拍 `reseat` 认得出它。
        let _ = m.commit_tasks(|b| {
            let Some(x) = b.received.iter_mut().find(|x| x.id == r.id && x.from == r.from) else {
                return;
            };
            match &opened {
                Ok(id) => x.sit(*id, now),
                Err(e) if !x.state.is_final() => {
                    x.result = Some(deliver::clean_text(e, 300));
                    x.become_state(TaskState::Failed(TaskFail::NotOpened));
                }
                Err(_) => {}
            }
        });
    }
}

impl Received {
    fn sit(&mut self, id: u32, now: u64) {
        self.seat.id = id;
        if let Some(o) = self.open.as_mut().filter(|o| o.at == 0) {
            o.at = now;
        }
        if self.state == TaskState::Cancelled {
            // 开到一半被取消了：开出来的这个要停掉。
            self.tell_cancel = true;
        } else {
            // 让派活那头知道是几号会话。
            self.seq += 1;
        }
    }
}

impl Mesh {
    /// 按会话身上的 key 认座位：开完没来得及记的，和重启后换了编号的。
    fn reseat(&mut self, tagged: &[(u32, String)]) {
        let now = (self.clock)();
        let _ = self.commit_tasks(|b| {
            for r in b.received.iter_mut().filter(|r| r.open.is_some() && !r.state.is_final()) {
                let k = key(&r.from, &r.id);
                if tagged.iter().any(|(id, t)| *t == k && *id == r.seat.id) {
                    continue;
                }
                if let Some((id, _)) = tagged.iter().find(|(_, t)| *t == k) {
                    r.sit(*id, now);
                }
            }
        });
    }
}

/// 做活的会话此刻怎么样。变了就加一号，走回报那条路告诉派活的电脑。
pub(super) fn watch(
    r: &mut Received,
    sessions: &[SessionInfo],
    idle: &HashMap<u32, u64>,
    now: u64,
) {
    let Some(s) = r.seat.find(sessions) else { return };
    let waits = matches!(s.state, SessionState::Asking | SessionState::Failed);
    let next = match r.state {
        TaskState::Queued => {
            let late = |o: &Opened| o.at != 0 && now.saturating_sub(o.at) >= OPEN_SECS;
            let stuck = r.open.as_ref().is_some_and(|o| waits || late(o));
            stuck.then_some(TaskNow::NeedsYou)
        }
        TaskState::Delivered if waits => Some(TaskNow::NeedsYou),
        TaskState::Delivered => {
            let quiet = idle.get(&s.id).is_some_and(|t| {
                now.saturating_sub((*t).max(r.delivered_at)) >= NUDGE_SECS
            });
            if s.state == SessionState::Working {
                Some(TaskNow::Working)
            } else if r.nudged && quiet {
                Some(TaskNow::Quiet)
            } else if r.now == Some(TaskNow::NeedsYou) {
                // 问题答完了，还没动起来。
                Some(TaskNow::Working)
            } else {
                r.now
            }
        }
        _ => None,
    };
    if next != r.now {
        r.now = next;
        r.seq += 1;
    }
}

// ---------- 派活那头 ----------

/// `dct task "要做什么" -p 项目`：先记下来，再挑。
#[allow(clippy::too_many_arguments)]
pub fn create(
    mesh: &Mutex<Mesh>,
    net: &dyn Net,
    text: &str,
    project: &str,
    need: Need,
    timeout_s: u64,
    from_session: Option<u32>,
) -> Result<(TaskView, TaskReach), MeshProblem> {
    let project = deliver::clean_text(project_of(project), MAX_PROJECT_CHARS);
    if project.is_empty() {
        return Err(MeshProblem::EmptyText);
    }
    let id = {
        let mut m = lock(mesh);
        if m.roster.is_none() {
            return Err(MeshProblem::NotLoggedIn);
        }
        let auto = Auto { project, need, ..Auto::default() };
        m.new_sent("", "", text, timeout_s, from_session, Some(auto))?.id
    };
    let reach = place(mesh, net, &id, false);
    let m = lock(mesh);
    let s = m.tasks.sent.iter().find(|s| s.id == id);
    s.map(|s| (m.view_sent(s), reach)).ok_or(MeshProblem::NoSuchTask(id))
}

/// 正在挑的那一件。命令行和后台都会来挑，同一件不能同时挑两台。
struct Placing<'a>(&'a Mutex<Mesh>, String);

impl Drop for Placing<'_> {
    fn drop(&mut self) {
        lock(self.0).placing.remove(&self.1);
    }
}

fn place(mesh: &Mutex<Mesh>, net: &dyn Net, id: &str, tell: bool) -> TaskReach {
    let (auto, members, me) = {
        let mut m = lock(mesh);
        let s = m.tasks.sent.iter().find(|s| s.id == id && s.state == TaskState::Waiting);
        let Some(auto) = s.and_then(|s| s.auto.clone()) else { return TaskReach::NoAnswer };
        let Some(r) = &m.roster else { return TaskReach::NoAnswer };
        let members: Vec<(String, String)> =
            r.roster.members.iter().map(|x| (x.name.clone(), x.endpoint.clone())).collect();
        if !m.placing.insert(id.to_string()) {
            return TaskReach::NoAnswer;
        }
        (auto, members, m.me.endpoint.clone())
    };
    let _one = Placing(mesh, id.to_string());
    let mut all = ask_all(mesh, net, &auto, &members, &me);
    loop {
        let (why, fail) = match choose(&all, &auto.need, DEFAULT_AGENT) {
            Choice::Go(p) => {
                let to = members[p.index].1.clone();
                let wire = lock(mesh).commit_tasks(|b| {
                    let s = b.sent.iter_mut().find(|s| s.id == id)?;
                    if s.state != TaskState::Waiting {
                        return None;
                    }
                    let a = s.auto.as_mut()?;
                    a.agent = p.agent.clone();
                    a.free_percent = p.free_percent;
                    a.attempt += 1;
                    a.why.clear();
                    s.to = to.clone();
                    // 先存下「派给了谁」再送：回信丢了只会再找同一台。
                    s.state = TaskState::Pending;
                    Some(assign_wire(s))
                });
                let Ok(Some(wire)) = wire else { return TaskReach::NoAnswer };
                let reach = exchange(mesh, net, &to, &wire, tell).err();
                // 那台明说眼下不行（别人抢先了一步）：换下一台。
                let back = lock(mesh).waiting_why(id);
                match back {
                    Some(w) => {
                        all[p.index].answer = Answer::No(w);
                        continue;
                    }
                    None => return reach.unwrap_or(TaskReach::Yes),
                }
            }
            Choice::Wait(w) => (w, false),
            // 已经在排队的，不因为某台恰好断了一下网就算失败。
            Choice::No(w) => {
                let blink = auto.checked_at != 0 && w.iter().any(|(_, w)| *w == Why::Offline);
                (w, !blink)
            }
        };
        let mut m = lock(mesh);
        let now = (m.clock)();
        let _ = m.commit_tasks(|b| {
            let Some(s) = b.sent.iter_mut().find(|s| s.id == id) else { return };
            if s.state != TaskState::Waiting {
                return;
            }
            if let Some(a) = s.auto.as_mut() {
                a.why = why;
                a.checked_at = now;
            }
            if fail {
                s.state = TaskState::Failed(TaskFail::NoComputer);
                s.tell_overdue = false;
                s.tell_result = tell && s.from.is_some();
            }
        });
        return TaskReach::Yes;
    }
}

impl Mesh {
    fn waiting_why(&self, id: &str) -> Option<Why> {
        let s = self.tasks.sent.iter().find(|s| s.id == id)?;
        if s.state != TaskState::Waiting {
            return None;
        }
        s.auto.as_ref()?.why.first().map(|(_, w)| w.clone())
    }
}

/// 每台都问一句，并排问，不攥着锁。顺序跟 `members` 一样。
fn ask_all(
    mesh: &Mutex<Mesh>,
    net: &dyn Net,
    auto: &Auto,
    members: &[(String, String)],
    me: &str,
) -> Vec<Candidate> {
    let inbox = lock(mesh).inbox.clone();
    let ask = |name: &str, ep: &str| {
        // 指名了别的电脑就不用问这台。
        if auto.need.on.as_ref().is_some_and(|on| on != name) {
            return Answer::No(Why::NoSuchComputer);
        }
        if ep == me {
            return match &inbox {
                Some(i) => Answer::Offer(i.offer(&auto.project)),
                None => Answer::No(Why::Restarting),
            };
        }
        let req = Request::TaskProbe { project: auto.project.clone() };
        match crate::mesh::call_remote(mesh, net, name, req) {
            Response::TaskOffer(o) => Answer::Offer(o),
            Response::Error(ErrorCode::RemoteControlOff) => Answer::No(Why::SwitchOff),
            // 旧版读不出这条请求，答的是「不许」（`take_remote_call`）。
            Response::Error(ErrorCode::RemoteForbidden) => Answer::No(Why::NeedsUpdate),
            _ => Answer::No(Why::Offline),
        }
    };
    std::thread::scope(|s| {
        let hs: Vec<_> = members
            .iter()
            .map(|(name, ep)| {
                let ask = &ask;
                let h = s.spawn(move || ask(name, ep));
                (name, ep, h)
            })
            .collect();
        hs.into_iter()
            .map(|(name, ep, h)| Candidate {
                name: name.clone(),
                is_me: ep == me,
                answer: h.join().unwrap_or(Answer::No(Why::Offline)),
            })
            .collect()
    })
}

/// 派活那条慢线程的一拍：排队的再挑一遍，做着活的电脑问一声还在不在。
pub fn place_tick(mesh: &Mutex<Mesh>, net: &dyn Net, asked_at: &mut u64) {
    let (waiting, peers) = {
        let m = lock(mesh);
        if m.inbox.as_ref().is_none_or(|i| i.draining() || i.settling()) {
            return;
        }
        let now = (m.clock)();
        let due = |s: &&Sent| {
            s.state == TaskState::Waiting
                && s.auto.as_ref().is_some_and(|a| now >= a.checked_at + EVERY_SECS)
        };
        let waiting: Vec<String> =
            m.tasks.sent.iter().filter(due).map(|s| s.id.clone()).collect();
        let mut peers = HashSet::new();
        if now >= *asked_at + EVERY_SECS {
            *asked_at = now;
            let open = m.tasks.sent.iter().filter(|s| !s.state.is_final());
            peers.extend(open.map(|s| s.to.clone()));
            peers.retain(|p| !p.is_empty() && *p != m.me.endpoint);
        }
        (waiting, peers)
    };
    std::thread::scope(|s| {
        for to in peers {
            s.spawn(move || {
                let ok = exchange(mesh, net, &to, &Wire::Ping, false).is_ok();
                let mut m = lock(mesh);
                if ok {
                    m.missed.remove(&to);
                } else {
                    *m.missed.entry(to).or_default() += 1;
                }
            });
        }
    });
    for id in waiting {
        place(mesh, net, &id, true);
    }
}

// ---------- 告诉用户 ----------

impl Mesh {
    pub(super) fn place_of(&self, s: &Sent) -> Option<Box<TaskPlace>> {
        let a = s.auto.as_ref()?;
        Some(Box::new(TaskPlace {
            project: a.project.clone(),
            computer: (!s.to.is_empty()).then(|| self.peer_name(&s.to)),
            free_percent: a.free_percent,
            why: a.why.clone(),
        }))
    }

    /// 自动派的活有了新情况，该说的话。**先记「说过了」再说**：宁可漏一句，
    /// 不说两遍。底栏那一份一起存下，等看板来取；返回的这一份发手机。
    pub fn task_news(&mut self) -> Vec<String> {
        let Some(lang) = self.inbox.as_ref().map(|i| i.lang()) else { return Vec::new() };
        let mut new: Vec<(String, Vec<Moment>, Vec<String>)> = Vec::new();
        for s in &self.tasks.sent {
            let Some(a) = &s.auto else { continue };
            let v = self.view_sent(s);
            let fresh: Vec<Moment> =
                moments(&v).into_iter().filter(|m| !a.told.contains(m)).collect();
            if !fresh.is_empty() {
                let texts = fresh.iter().map(|m| crate::i18n::msg::task_news(lang, &v, *m));
                new.push((s.id.clone(), fresh.clone(), texts.collect()));
            }
        }
        if new.is_empty() {
            return Vec::new();
        }
        let saved = self.commit_tasks(|b| {
            for (id, fresh, texts) in &new {
                let s = b.sent.iter_mut().find(|s| s.id == *id);
                if let Some(a) = s.and_then(|s| s.auto.as_mut()) {
                    a.told.extend(fresh);
                }
                b.news.extend(texts.iter().cloned());
            }
            let extra = b.news.len().saturating_sub(MAX_NEWS);
            b.news.drain(..extra);
        });
        match saved {
            Ok(()) => new.into_iter().flat_map(|(_, _, t)| t).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// 看板来取底栏要说的话，拿走就没有了。
    pub fn take_task_news(&mut self) -> Vec<String> {
        if self.tasks.news.is_empty() {
            return Vec::new();
        }
        self.commit_tasks(|b| std::mem::take(&mut b.news)).unwrap_or_default()
    }
}

fn moments(v: &TaskView) -> Vec<Moment> {
    match v.state {
        TaskState::Done => vec![Moment::Done],
        TaskState::Failed(_) => vec![Moment::Failed],
        TaskState::Cancelled | TaskState::Waiting => vec![],
        _ if v.lost => vec![Moment::Lost],
        TaskState::Pending => vec![],
        TaskState::Queued | TaskState::Delivered => {
            let mut m = vec![Moment::Sent];
            m.extend(match v.now {
                Some(TaskNow::NeedsYou) => Some(Moment::NeedsYou),
                Some(TaskNow::Quiet) => Some(Moment::Quiet),
                _ => None,
            });
            m
        }
    }
}

pub fn open_tick_catching(mesh: &Mutex<Mesh>) {
    catching(mesh, "task_open", || open_tick(mesh));
}

pub fn place_tick_catching(mesh: &Mutex<Mesh>, net: &dyn Net, asked_at: &mut u64) {
    catching(mesh, "task_place", || place_tick(mesh, net, asked_at));
}

#[cfg(test)]
mod tests;
````

`src/projects.rs`

````diff
@@ impl Store {
     }
 
+    /// 只认这个项目自己的记录，不拿全局的凑：派活时「没用过」要落到默认的
+    /// agent 上，不是落到用户在别的项目里刚用过的那个。
+    pub fn own_profile_for(&self, dir: &Path) -> Option<String> {
+        self.project_profiles.get(&key_of(dir)).cloned()
+    }
+
     /// 记一笔「这个项目上次用的 agent」。同时刷新全局兜底值——一个刚被
     /// `p` 摆上看板、从没开过会话的新项目，`n` 该给的是「你最近在用的那个」，
````

`src/proto.rs`

````diff
@@ use crate::git::FileStat;
 use crate::profile::ProfileStatus;
 use crate::pty::ScreenSpan;
+use crate::mesh::task::choose::{Need, Offer, Why};
 use crate::sys::load::MachineLoad;
 use crate::session::{ScrollBy, ScrollState, SessionInfo, SessionState};
@@ use crate::session::{ScrollBy, ScrollState, SessionInfo, SessionState};
 /// `Response::TaskSent` / `Task` / `Tasks`，`MeshProblem` 多了 `NoSuchTask` /
 /// `TaskNotYours` / `TaskNotStarted` / `TaskClosed` / `TooManyTasks` / `EmptyText`。
+/// 自动挑电脑：`TaskNew` / `TaskNews` / `TaskProbe`、`Response::TaskNews` /
+/// `TaskOffer`、`PeerLoad.age_s`。
 pub const PROTOCOL_VERSION: u32 = 32;
 
@@ pub enum Request {
         from_session: Option<u32>,
     },
+    /// 说一句要做什么，dct 挑一台电脑、新开一个会话去做。
+    TaskNew {
+        text: String,
+        /// 项目名（文件夹最后一段）。
+        project: String,
+        need: Need,
+        timeout_s: u64,
+        from_session: Option<u32>,
+    },
+    /// 看板底栏要说的话；拿走就不再给。
+    TaskNews,
+    /// 派活的电脑问这一台「这个项目你现在能接吗」，经 `RemoteCall` 来。
+    TaskProbe {
+        project: String,
+    },
     /// 这台电脑派出去的、收到的活。
     TaskList,
@@ impl std::fmt::Debug for Request {
                 .field("from_session", from_session)
                 .finish(),
+            Request::TaskNew {
+                text,
+                project,
+                need,
+                timeout_s,
+                from_session,
+            } => f
+                .debug_struct("TaskNew")
+                .field("text_chars", &text.chars().count())
+                .field("project", project)
+                .field("need", need)
+                .field("timeout_s", timeout_s)
+                .field("from_session", from_session)
+                .finish(),
+            Request::TaskNews => write!(f, "TaskNews"),
+            Request::TaskProbe { project } => f
+                .debug_struct("TaskProbe")
+                .field("project", project)
+                .finish(),
             Request::TaskList => write!(f, "TaskList"),
             Request::TaskCancel { id, from_session } => f
@@ pub enum Response {
     /// 对 [`Request::TaskSend`] 的回答：活已经记下了，`reach` 说对方收到没有。
     TaskSent { task: TaskView, reach: TaskReach },
+    TaskNews(Vec<String>),
+    TaskOffer(Offer),
     /// 对 [`Request::TaskCancel`] / [`Request::TaskDone`] 的回答。
     Task(TaskView),
@@ pub enum TaskState {
     Failed(TaskFail),
     Cancelled,
+    /// 还没有合适的电脑，排着队。
+    Waiting,
+}
+
+/// 做活的会话此刻的样子。「停下了」不是「完成」。
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
+pub enum TaskNow {
+    Working,
+    NeedsYou,
+    /// 提醒过了还是闲着，没有交。
+    Quiet,
 }
 
@@ pub enum TaskFail {
     /// 那台电脑已经不在组里。
     PeerRemoved,
+    /// 没有一台电脑合适，原因在 `TaskView::why`。
+    NoComputer,
+    /// 会话没开起来。
+    NotOpened,
 }
 
@@ pub enum TaskRefusal {
     NotSaved,
     BadText,
+    /// 不能在那台上新开会话。
+    Cannot(Why),
 }
 
@@ pub struct TaskView {
     pub created_at: u64,
     pub overdue: bool,
+    #[serde(default)]
+    pub now: Option<TaskNow>,
+    /// 做活的那台电脑联系不上。
+    #[serde(default)]
+    pub lost: bool,
+    /// dct 自己挑电脑的才有。
+    #[serde(default)]
+    pub auto: Option<Box<TaskPlace>>,
+}
+
+/// 自动派的活：哪个项目、挑中了谁、没挑中的为什么。
+#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
+#[serde(default)]
+pub struct TaskPlace {
+    pub project: String,
+    /// 挑中的电脑；还在排队是空的。
+    pub computer: Option<String>,
+    pub free_percent: Option<u8>,
+    pub why: Vec<(String, Why)>,
 }
 
@@ pub enum SendOutcome {
 
 /// 多电脑眼下的样子。**不带任何钥匙或令牌**——只有公开的名字、端点、数字。
-#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
 pub struct MeshView {
     /// 有没有中转令牌（`dct login` 过）。
@@ pub struct MeshView {
 }
 
-#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
 pub struct MemberView {
     pub name: String,
@@ pub enum MeshProblem {
     /// 已经有结果或者取消了。
     TaskClosed,
+    /// 派出来的会话不能再派。
+    FromTaskSession,
     /// 任务记录读不了（更新的 dct 写的，或者磁盘出错），先不动它。
     TasksLocked(String),
````


- [ ] **Step 4: run.** `cargo test --lib` and clippy pass.
- [ ] **Step 5: commit.** `git add -A && git commit -m "feat(mesh): place a task on a computer, open a session for it and follow it"`

## Task 5: The command, the board line, the phone

**Files:** `src/mesh/task_cli.rs`, `src/mesh/cli.rs`, `src/main.rs`, `src/i18n.rs`, `src/bridge.rs`, `src/daemon.rs`, `src/ui/mod.rs`, `src/ui/app.rs`, `README.md`, `README.zh-CN.md`.

**Consumes:** `Request::{TaskNew, TaskNews}`, `Mesh::task_news`, `i18n::msg::{task_placed, task_whys, task_now}`.

**Produces:** `BridgeHandle::say(&self, text: &str)` (one plain message to the paired owner, never repeated); the commands `dct task "<text>" [-p <project>] [--on <computer>] [--gpu] [--os macos|linux|windows] [--agent <name>] [--timeout <time>]`, `dct tasks`, `dct task stop <id>`.

The first argument is an address only if text follows it, or if the part before `/` is a computer in the group. Without `-p` the project is the nearest folder above that holds `.git`, otherwise the current folder.

- [ ] **Step 1: failing tests.**

`src/bridge.rs`

````diff
@@ mod tests {
     // ---- get_me / 轮询主循环：mock channel，不碰网络 ----
 
+    /// 派活的消息：发给主人，只发一次；没有主人就丢掉，不攒着。
+    #[test]
+    fn a_plain_line_goes_to_the_owner_once() {
+        let (b, spy) = Bridge::for_test_with_writer();
+        let h = handle_around(b);
+        h.say("任务 #a1b2c3 完成");
+        h.bridge.send_plain();
+        h.bridge.send_plain();
+        assert_eq!(*spy.replies.lock().unwrap(), ["任务 #a1b2c3 完成"]);
+        *h.bridge.owner.lock().unwrap() = None;
+        h.say("x");
+        h.bridge.send_plain();
+        assert!(h.bridge.plain.lock().unwrap().is_empty());
+    }
+
     /// 可编程的 mock：`get_me` 给定的一个结果，`poll`/`drain` 各自是一串
     /// 排好队的结果，用完就返回空批次/0（不是错误）——这是两条**独立**
````

`src/mesh/task_cli.rs`

````diff
@@ fn show(
 mod tests {
     use super::*;
-    use crate::proto::{MeshProblem, TaskFail, TaskReach, TaskRefusal};
+    use crate::mesh::task::choose::Why;
+    use crate::proto::{MeshProblem, TaskFail, TaskNow, TaskPlace, TaskReach, TaskRefusal};
 
     fn view(state: TaskState) -> TaskView {
@@ mod tests {
         let mut answer = Some(r);
         let mut call = |req: Request| {
+            if matches!(req, Request::MeshStatus) {
+                // 组里有一台叫 A 的。
+                return Ok(Response::Mesh(crate::proto::MeshView {
+                    members: vec![crate::proto::MemberView {
+                        name: "A".into(),
+                        ..Default::default()
+                    }],
+                    ..Default::default()
+                }));
+            }
             seen = serde_json::to_string(&req).unwrap();
             Ok(answer.take().expect("只该问一次"))
@@ mod tests {
         let (o, e) = (&mut out, &mut err);
         let code = match cmd {
-            "task" => task(&mut call, o, e, Lang::Zh, &args, Some(1), &p, 8200),
+            "task" => task(&mut call, o, e, Lang::Zh, &args, Some(1), &p, "proj", 8200),
             _ => done(&mut call, o, e, Lang::Zh, &args, Some(1), &p),
         };
@@ mod tests {
     }
 
+    /// 不写给谁 = 让 dct 挑。要做的事里有 `/` 不算写了给谁。
+    #[test]
+    fn a_task_without_an_address_lets_dct_choose() {
+        let waiting = || {
+            let mut v = view(TaskState::Waiting);
+            v.peer = String::new();
+            v.auto = Some(Box::new(TaskPlace {
+                project: "proj".into(),
+                why: vec![("B".into(), Why::ProjectBusy)],
+                ..Default::default()
+            }));
+            Response::TaskSent { task: v, reach: TaskReach::Yes }
+        };
+        let (c, out, _, seen) = run("task", &["把src/main.rs修好"], "", waiting());
+        assert!(seen.contains("TaskNew") && seen.contains(r#""project":"proj""#), "{seen}");
+        assert!(c == 0 && out.contains("在排队") && out.contains("B：这个项目里有会话"), "{out}");
+
+        let args = [
+            "A/b 都看一遍", "-p", "/w/dc-terminal/", "--on", "gb10", "--gpu", "--os", "linux",
+            "--agent", "codex", "--timeout", "30m",
+        ];
+        let (_, _, _, seen) = run("task", &args, "", waiting());
+        let want = r#"{"TaskNew":{"text":"A/b 都看一遍","project":"dc-terminal","need":{"on":"gb10","gpu":true,"os":"linux","agent":"codex"},"timeout_s":1800,"from_session":1}}"#;
+        assert_eq!(seen, want);
+
+        let no = || {
+            let Response::TaskSent { mut task, reach } = waiting() else { unreachable!() };
+            task.state = TaskState::Failed(TaskFail::NoComputer);
+            Response::TaskSent { task, reach }
+        };
+        let (c, out, err, _) = run("task", &["x"], "", no());
+        assert!(c == 1 && out.is_empty() && err.contains("B：这个项目里有会话"), "{err}");
+
+        let mut v = view(TaskState::Delivered);
+        v.now = Some(TaskNow::NeedsYou);
+        let all = Response::Tasks { tasks: vec![v], damaged: None };
+        let (_, out, _, _) = run("task", &["list"], "", all);
+        assert!(out.contains("已送达，要你回答"), "{out}");
+    }
+
     #[test]
     fn bad_arguments_print_usage_and_ask_nothing() {
@@ mod tests {
             &["show"],
             &["cancel"],
-            &["whatever"],
+            &["list", "x"],
+            &["看代码", "--os", "dos"],
+            &["看代码", "--what"],
             &["A/b"],
             &["A/b", "x", "--timeout"],
````


- [ ] **Step 2: run.** `cargo test --lib` does not compile: `say`, `send_plain` and the new parsed form are missing.
- [ ] **Step 3: implement.**

`README.md`

````diff
@@ dct send Mac/#3 "run the Windows tests"
   the new computer tells you what it ended up as. To pick your own:
   `dct join 482913 --name work-pc`.
+- **Let dct pick the computer**: `dct task "<what to do>" -p <project>` picks a suitable computer
+  in the group, opens a new session there and gives it the task; without `-p` it uses the
+  project you are in. `--on <computer>`, `--gpu`, `--os macos|linux|windows` and
+  `--agent claude|codex` narrow the choice. If the project is busy everywhere, the task waits and
+  dct looks again every minute. `dct tasks` shows every task; `dct task stop <id>` ends one and
+  the session opened for it. dct says so on the board, and on Telegram if you set it up, when a
+  task goes out, is done, fails, needs your answer, stops without reporting, or its computer cannot
+  be reached. Other computers must allow "let my other computers operate this one" (off by
+  default); this computer does not need it. Only claude and codex can be picked so far.
 - **Tasks**: `dct task <computer>/<session> "<what to do>"` hands work to another session and
   follows it until there is a result. It starts when that session is free; the session hands
````

`README.zh-CN.md`

````diff
@@ dct send Mac/#3 "跑一下 Windows 测试"
   `--name` 起的名字也一样，新电脑会告诉你最后叫什么）。想自己起名：
   `dct join 482913 --name 公司电脑`。
+- **让 dct 挑电脑**：`dct task "<要做的事>" -p <项目>` 在组里挑一台合适的电脑，新开一个会话
+  去做；不写 `-p` 就是你现在所在的项目。`--on <电脑名>`、`--gpu`、`--os macos|linux|windows`、
+  `--agent claude|codex` 可以限定范围。这个项目到处都在忙就排队，每分钟再看一次。`dct tasks`
+  看全部；`dct task stop <编号>` 停掉，为它新开的会话也一起停。派出、完成、失败、要你回答、
+  停下了没回报、联系不上，看板底栏各说一次，配了 Telegram 也发一条。别的电脑要打开「允许我
+  的其他电脑操作这台」（默认关），派给这台自己不用。目前只会挑 claude 和 codex。
 - **派活**：`dct task <电脑名>/<会话名> "<要做的事>"` 把一件事交给另一个会话，跟到有
   结果为止。对方空下来才开始；做完它用 `dct done <编号> "<结果>"` 交，结果自动送回派活的
````

`src/bridge.rs`

````diff
@@ pub struct Bridge {
     /// 只负责「进来一条、满了丢最旧的」这条规则本身，不管调用方是谁。
     outbound: Mutex<VecDeque<Event>>,
+    /// 派活的消息：现成的一句话，不属于本机哪个会话，所以不进映射表。
+    plain: Mutex<VecDeque<String>>,
     /// 推送消息 id -> 那条推送来自哪个会话（`RouteInput::map`）。**只有
     /// 只关涉一个会话的推送才会进这张表**——`route()` 的规则 1 只认识
@@ impl Bridge {
             persist_owner,
             outbound: Mutex::new(VecDeque::new()),
+            plain: Mutex::new(VecDeque::new()),
             outbound_map: Mutex::new(VecDeque::new()),
             ambiguous_pushes: Mutex::new(VecDeque::new()),
@@ impl Bridge {
                 return;
             }
+            self.send_plain();
             let events = self.drain_outbound();
             if events.is_empty() {
@@ impl Bridge {
     }
 
+    /// 把 `plain` 里的话发出去。没有主人、发送失败都不留着重发，理由同上。
+    fn send_plain(&self) {
+        let texts: Vec<String> = recover(self.plain.lock()).drain(..).collect();
+        let Some(to) = *recover(self.owner.lock()) else {
+            return;
+        };
+        for t in texts {
+            let _ = self.ch.send(to, &t);
+        }
+    }
+
     /// Task 9 遗留的那一半：把 `merge()` 产的纯元数据消息，跟"这个 agent
     /// 是不是在等一个选择"这件事拼到一起。
@@ impl BridgeHandle {
     }
 
+    /// 发一句现成的话给主人。
+    pub fn say(&self, text: &str) {
+        let mut q = recover(self.bridge.plain.lock());
+        if q.len() >= QUEUE_CAP {
+            q.pop_front();
+        }
+        q.push_back(text.to_string());
+    }
+
     /// `PhoneUnpair` 的落地点：忘掉主人，重新打开配对，线程继续跑，
     /// 不用重启。
````

`src/daemon.rs`

````diff
@@ pub(crate) fn run_with_hooks(
         let mc = mesh_ctl.clone();
         let note_mgr = mgr.clone();
+        let news_bridge = bridge.clone();
         std::thread::spawn(move || loop {
             std::thread::sleep(crate::mesh::deliver::TICK);
@@ pub(crate) fn run_with_hooks(
                 crate::mesh::task::auto::open_tick_catching(&m);
                 crate::mesh::task::tick_catching(&m);
+                let news = recover(m.lock()).task_news();
+                if let Some(b) = recover(news_bridge.lock()).as_ref() {
+                    news.iter().for_each(|t| b.say(t));
+                }
                 // 有人用邀请码进了组：新名单发给组里其余的电脑（`invite::flush_outbox`）。
                 crate::mesh::invite::flush_outbox(&m, n.as_ref());
````

`src/i18n.rs`

````diff
@@ pub mod msg {
         t!(
             lang,
-            en: "Usage: dct task <computer>/<session or #number> \"<what to do>\" [--timeout 2h] | dct task list | dct task show <id> | dct task cancel <id>".to_string(),
-            zh: "用法：dct task <电脑名>/<会话名或 #编号> \"<要做的事>\" [--timeout 2h] | dct task list | dct task show <编号> | dct task cancel <编号>".to_string(),
+            en: "Usage: dct task \"<what to do>\" [-p project] [--on computer] [--gpu] [--os macos|linux|windows] [--agent claude|codex] [--timeout 2h] | dct task <computer>/<session or #number> \"<what to do>\" [--timeout 2h] | dct tasks | dct task show <id> | dct task stop <id>".to_string(),
+            zh: "用法：dct task \"<要做的事>\" [-p 项目] [--on 电脑名] [--gpu] [--os macos|linux|windows] [--agent claude|codex] [--timeout 2h] | dct task <电脑名>/<会话名或 #编号> \"<要做的事>\" [--timeout 2h] | dct tasks | dct task show <编号> | dct task stop <编号>".to_string(),
         )
     }
````

`src/main.rs`

````diff
@@ dct —— vibe coding 终端
                    给另一台电脑上的会话留一句话；会话名也可以写 #编号。
                    那边空着就马上敲进去，忙就排队
+  dct task \"<要做的事>\" [-p 项目] [--on 电脑名] [--gpu] [--os macos|linux|windows] [--agent claude|codex]
+                   dct 挑一台合适的电脑，新开一个会话去做；都在忙就排队
   dct task <电脑名>/<会话名> \"<要做的事>\" [--timeout 2h]
                    把一件事派给一个会话，跟到有结果为止：对方不在线就存着、上线再送，
                    做完结果自动送回来。没写正文就从标准输入读
-  dct task list    派出去的、收到的活，各做到哪一步
+  dct tasks        派出去的、收到的活，各做到哪一步
   dct task show <编号>    看一件活的全文和结果
-  dct task cancel <编号>  不用做了
+  dct task stop <编号>    不用做了；为它新开的会话会停掉
   dct done <编号> \"<结果>\"           做完了，把结果交回去（在接活的会话里敲）
   dct done <编号> --failed \"<原因>\"  做不了
@@ fn main() -> Result<()> {
         Some("board") => std::process::exit(dct::board::cli::run(&args[1..])),
         Some("login") | Some("invite") | Some("join") | Some("peers") | Some("send")
-        | Some("task") | Some("done") => {
+        | Some("task") | Some("tasks") | Some("done") => {
             std::process::exit(dct::mesh::cli::run(&args))
         }
````

`src/mesh/cli.rs`

````diff
@@ fn dispatch(
             send(call, out, err, lang, rest, from)
         }
-        "task" | "done" => {
+        "task" | "tasks" | "done" => {
             let from = std::env::var(crate::session::SESSION_ID_ENV)
                 .ok()
                 .and_then(|v| v.trim().parse().ok());
             let piped = || super::task_cli::read_piped(std::io::stdin());
-            if cmd == "task" {
-                super::task_cli::task(call, out, err, lang, rest, from, &piped, unix_now())
+            if cmd == "tasks" {
+                let list = ["list".to_string()];
+                super::task_cli::task(call, out, err, lang, &list, from, &piped, &super::task_cli::here(), unix_now())
+            } else if cmd == "task" {
+                super::task_cli::task(call, out, err, lang, rest, from, &piped, &super::task_cli::here(), unix_now())
             } else {
                 super::task_cli::done(call, out, err, lang, rest, from, &piped)
````

`src/mesh/task_cli.rs`

````diff
@@ use std::io::{IsTerminal, Read, Write};
 
 use super::cli::{say_error, Call};
+use super::deliver::split_address;
+use super::task::auto::project_of;
+use super::task::choose::Need;
 use crate::i18n::{msg, Lang};
-use crate::proto::{ErrorCode, Request, Response, TaskState, TaskView};
+use crate::proto::{ErrorCode, Request, Response, TaskFail, TaskState, TaskView};
 
 const DEFAULT_TIMEOUT_SECS: u64 = 2 * 3600;
@@ pub(super) fn task(
     from_session: Option<u32>,
     piped: &dyn Fn() -> String,
+    here: &str,
     now: u64,
 ) -> i32 {
@@ pub(super) fn task(
             None => 1,
         },
-        ["cancel", id] => {
+        ["stop" | "cancel", id] => {
             let id = id.to_string();
             match ask(call, Request::TaskCancel { id, from_session }, err, lang) {
@@ pub(super) fn task(
             }
         }
-        // 地址里一定有 `/`；`list`、`cancel` 少了参数之类的都落到用法上。
-        [to, ..] if to.contains('/') => {
+        // 第一个词里有 `/`、后面还有正文：指名派给一个会话。
+        [to, ..] if is_address(args, call) => {
             let Some((timeout_s, mut text)) = split_timeout(&args[1..]) else {
                 return usage(err);
@@ pub(super) fn task(
             }
         }
-        _ => usage(err),
+        // 少了编号的，别当成要做的事派出去。
+        ["list" | "show" | "stop" | "cancel", ..] | [] => usage(err),
+        _ => {
+            let Some(req) = parse_new(args, here, from_session) else {
+                return usage(err);
+            };
+            match ask(call, req, err, lang) {
+                Some(Response::TaskSent { task, .. }) => {
+                    if let TaskState::Failed(why) = &task.state {
+                        let (why, whys) = (msg::task_fail(lang, why), msg::task_whys(lang, &task));
+                        let _ = writeln!(err, "#{}  {why}{whys}", task.id);
+                        return 1;
+                    }
+                    let _ = writeln!(out, "{}", msg::task_placed(lang, &task));
+                    0
+                }
+                Some(r) => unexpected(r, err, lang),
+                None => 1,
+            }
+        }
+    }
+}
+
+/// 第一个词是不是「电脑/会话」。要做的事里也常有 `/`（`把 src/main.rs 修好`），
+/// 所以后面没跟着正文的时候，看 `/` 前面是不是组里一台电脑的名字。
+fn is_address(args: &[String], call: Call) -> bool {
+    let Some((first, rest)) = args.split_first() else {
+        return false;
+    };
+    let flag = |w: &String| matches!(w.as_str(), "-p" | "--on" | "--gpu" | "--os" | "--agent");
+    if rest.iter().any(flag) {
+        return false;
+    }
+    let Some((machine, _)) = split_address(first) else {
+        return false;
+    };
+    if split_timeout(rest).is_none_or(|(_, text)| !text.trim().is_empty()) {
+        return true;
+    }
+    match call(Request::MeshStatus) {
+        Ok(Response::Mesh(v)) => {
+            v.members.iter().any(|m| m.name == machine || m.endpoint == machine)
+        }
+        _ => false,
     }
 }
 
+/// `dct task "要做的事" [-p …] [--on …] …`。`None` = 用法不对。
+fn parse_new(args: &[String], here: &str, from_session: Option<u32>) -> Option<Request> {
+    let (mut project, mut need) = (here.to_string(), Need::default());
+    let (mut words, mut timeout_s) = (Vec::new(), DEFAULT_TIMEOUT_SECS);
+    let mut it = args.iter().map(String::as_str);
+    while let Some(a) = it.next() {
+        match a {
+            "-p" => project = project_of(it.next()?).to_string(),
+            "--on" => need.on = Some(it.next()?.to_string()),
+            "--gpu" => need.gpu = true,
+            "--os" => {
+                let os = it.next().filter(|o| ["macos", "linux", "windows"].contains(o))?;
+                need.os = Some(os.to_string());
+            }
+            "--agent" => need.agent = Some(it.next()?.to_string()),
+            "--timeout" => timeout_s = parse_span(it.next()?)?,
+            _ if a.starts_with("--timeout=") => timeout_s = parse_span(&a["--timeout=".len()..])?,
+            _ if a.starts_with('-') => return None,
+            _ => words.push(a),
+        }
+    }
+    let text = words.join(" ");
+    if text.trim().is_empty() || project.is_empty() {
+        return None;
+    }
+    Some(Request::TaskNew { text, project, need, timeout_s, from_session })
+}
+
+/// 没写 `-p` 时的项目：从当前文件夹往上找到有 `.git` 的那一层，没有就是当前文件夹。
+pub(super) fn here() -> String {
+    let cwd = std::env::current_dir().unwrap_or_default();
+    let root = cwd.ancestors().find(|d| d.join(".git").exists()).unwrap_or(&cwd);
+    project_of(&root.to_string_lossy()).to_string()
+}
+
 pub(super) fn done(
     call: Call,
@@ fn line(lang: Lang, t: &TaskView, now: u64) -> String {
         .collect();
     let here = t.session.map(|n| format!("  [{n}]")).unwrap_or_default();
+    let peer = match &t.auto {
+        Some(a) if t.peer.is_empty() => format!("{}：—", a.project),
+        Some(a) => format!("{}：{}", a.project, t.peer),
+        None => t.peer.clone(),
+    };
+    let whys = match t.state {
+        TaskState::Waiting | TaskState::Failed(TaskFail::NoComputer) => msg::task_whys(lang, t),
+        _ => String::new(),
+    };
     format!(
-        "#{}  {}{here}  {}  {}\n    {first}",
+        "#{}  {peer}{here}  {}{}  {}\n    {first}{whys}",
         t.id,
-        t.peer,
         msg::task_state(lang, &t.state, t.overdue),
+        msg::task_now(lang, t),
         msg::task_ago(lang, now.saturating_sub(t.created_at)),
     )
@@ fn show(
         let _ = writeln!(
             out,
-            "{title}\n#{}  {}  {}  {}\n\n{}",
+            "{title}\n#{}  {}  {}{}  {}{}\n\n{}",
             t.id,
             t.peer,
             msg::task_state(lang, &t.state, t.overdue),
+            msg::task_now(lang, t),
             msg::task_ago(lang, now.saturating_sub(t.created_at)),
+            msg::task_whys(lang, t),
             t.body
         );
````

`src/ui/app.rs`

````diff
@@ pub struct App {
     /// 上次问 `DrainStatus` 的时刻，压到一秒一次。
     pub drain_last_fetch: Option<std::time::Instant>,
+    /// 上次取派活消息的时刻，见 `poll_task_news`。
+    pub task_news_last_fetch: Option<std::time::Instant>,
     /// 看板上「我的电脑」那一块：多电脑现状、加入确认、留言计数。后台线程
     /// 每 5 秒问一次，见 `computers::poll`。
@@ impl App {
             drain: None,
             drain_last_fetch: None,
+            task_news_last_fetch: None,
             mesh: Default::default(),
             last_public_title: String::new(),
````

`src/ui/mod.rs`

````diff
@@ pub fn run(
         // dct 是不是正在准备重启——每一屏都要，同 `live::poll_status`。
         poll_drain(&mut app, std::time::Instant::now());
+        poll_task_news(&mut app, std::time::Instant::now());
         // 别的电脑：起停后台线程、告诉它们在看哪几个、收它们的消息；这台
         // 被谁操作着。每一屏都要——会话底栏也亮在场提示。
@@ fn poll_drain(app: &mut App, now: std::time::Instant) {
 }
 
+/// 多久取一次派活的消息。
+const TASK_NEWS_EVERY: Duration = Duration::from_secs(2);
+
+/// 派活的消息说在底栏。**取走就没有第二份**，所以只在底栏空着、也没在直播
+/// （直播的横幅会盖住它）的时候取；取不成的留在后台，下一次再说。
+fn poll_task_news(app: &mut App, now: std::time::Instant) {
+    if !app.connected || !app.message.text.is_empty() || live::is_live(&app.live) {
+        return;
+    }
+    if app
+        .task_news_last_fetch
+        .is_some_and(|t| now.saturating_duration_since(t) < TASK_NEWS_EVERY)
+    {
+        return;
+    }
+    app.task_news_last_fetch = Some(now);
+    if let Ok(Response::TaskNews(news)) = app.client().and_then(|c| c.call(Request::TaskNews)) {
+        if !news.is_empty() {
+            app.message = news.join(" · ").replace('\n', " ").into();
+        }
+    }
+}
+
 /// 多久问一次本机的「远程操作」开关和在场名单。本机调用，便宜；在场窗口是
 /// 10 秒，3 秒一问够让提示跟得上。
````


- [ ] **Step 4: run.** `cargo test --lib` and clippy pass.
- [ ] **Step 5: commit.** `git commit -am "feat(cli): dct task picks the computer, and the board and phone say how it went"`

## Task 6: Prove it with real processes

**Files:** `tests/mesh_e2e.rs`.

**Consumes:** the branch's `build_srv`, `ChildGuard` and relay helpers in the same file.

The tests start a real relay and two real daemons with their own homes, and a shell script stands in for the agent. One test covers the switch, done, needs an answer, the queue, a restart of the originator, and a computer that disappears and comes back. The other covers stopping without a report. They use the real intervals, so they take about 6 and 11 minutes; that is why they are ignored by default.

- [ ] **Step 1: add the tests.**

`tests/mesh_e2e.rs`

````diff
@@ fn two_computers_join_and_leave_a_message_over_a_real_relay() {
     let _ = b.call(Request::Kill { id: sid });
 }
+
+// ---------- 派活 ----------
+
+#[cfg(unix)]
+use dct::{
+    mesh::task::choose::{Need, Why},
+    proto::{TaskFail, TaskNow, TaskView},
+};
+
+/// 一台能被杀掉、再起来的「电脑」：守护进程是子进程，家目录是临时的。
+#[cfg(unix)]
+struct Pc {
+    home: tempfile::TempDir,
+    child: Option<ChildGuard>,
+}
+
+/// 干活的替身：等到整段话，按正文第一行演一种结局。
+#[cfg(unix)]
+const WORKER: &str = r#"stty -icanon -echo min 1
+printf 'WORKER-BOX\n'
+all=
+while IFS= read -r l; do
+  all="$all$l "
+  case "$l" in *"dct done "*) n=${l#*dct done }; n=${n%% *};; *"照样先问用户"*) break;; esac
+done
+printf '\033[2J\033[HBUSY\n'
+case "$all" in
+  *FINISH*) "$DCT_BIN" done "$n" "测试都过了" ;;
+  *NESTED*) "$DCT_BIN" task "再派一个" -p proj > "$HOME/nested.txt" 2>&1; "$DCT_BIN" done "$n" "试过了" ;;
+  *LATER*) while [ ! -e "$HOME/go" ]; do sleep 0.2; done; "$DCT_BIN" done "$n" "晚到的结果" ;;
+  *ASK*) printf '\033[2J\033[HASKING\n'; exec cat ;;
+esac
+printf '\033[2J\033[HRESTING\n'
+exec cat
+"#;
+
+#[cfg(unix)]
+impl Pc {
+    fn new(name: &str, gateway: &str, relay: &str) -> Pc {
+        let home = tempfile::tempdir().unwrap();
+        let d = home.path().join(".dct");
+        std::fs::create_dir_all(d.join("profiles")).unwrap();
+        std::fs::create_dir_all(d.join("mesh")).unwrap();
+        std::fs::write(d.join("mesh").join("name"), name).unwrap();
+        std::fs::write(
+            d.join("profiles").join("dc.toml"),
+            format!("name = \"dc\"\ncommand = [\"echo\"]\npairable = true\n\n[api]\nbase_url = \"{gateway}/v1\"\nwire = \"anthropic\"\n"),
+        )
+        .unwrap();
+        let script = home.path().join("worker.sh");
+        std::fs::write(&script, WORKER).unwrap();
+        std::fs::write(
+            d.join("profiles").join("worker.toml"),
+            format!(
+                "name = \"worker\"\ncommand = [\"/bin/sh\", \"{}\"]\nis_agent = true\nready_pattern = \"WORKER-BOX\"\nidle_pattern = \"WORKER-BOX|RESTING\"\nbusy_pattern = \"BUSY\"\nask_pattern = \"ASKING\"\n",
+                script.display()
+            ),
+        )
+        .unwrap();
+        std::fs::write(d.join("config.toml"), format!("[mesh]\nrelay = \"{relay}\"\n")).unwrap();
+        let mut pc = Pc { home, child: None };
+        pc.start();
+        pc
+    }
+
+    fn sock(&self) -> PathBuf {
+        self.home.path().join(".dct").join("daemon.sock")
+    }
+
+    fn start(&mut self) {
+        let bin = env!("CARGO_BIN_EXE_dct");
+        let child = Command::new(bin)
+            .arg("daemon")
+            .env("HOME", self.home.path())
+            .env("DCT_BIN", bin)
+            .env_remove("DCT_SESSION_ID")
+            .stdin(Stdio::null())
+            .stdout(Stdio::null())
+            .stderr(Stdio::null())
+            .spawn()
+            .unwrap();
+        self.child = Some(ChildGuard(child));
+        wait_until("后台起来", Duration::from_secs(10), || Client::connect(&self.sock()).ok());
+    }
+
+    /// 硬杀：最坏的一种重启。
+    fn kill(&mut self) {
+        self.child = None;
+    }
+
+    fn call(&self, req: Request) -> Response {
+        let mut c = Client::connect(&self.sock()).unwrap();
+        c.call_within(req, Duration::from_secs(60)).unwrap()
+    }
+
+    fn task(&self, text: &str) -> TaskView {
+        let need = Need { agent: Some("worker".into()), ..Default::default() };
+        match self.call(Request::TaskNew {
+            text: text.into(),
+            project: "proj".into(),
+            need,
+            timeout_s: 7200,
+            from_session: None,
+        }) {
+            Response::TaskSent { task, .. } => task,
+            other => panic!("{other:?}"),
+        }
+    }
+
+    fn until(&self, what: &str, id: &str, ok: impl Fn(&TaskView) -> bool) -> TaskView {
+        // 断线、没回报都按分钟算，所以等得久。
+        let deadline = Instant::now() + Duration::from_secs(900);
+        let mut last = None;
+        while Instant::now() < deadline {
+            if let Response::Tasks { tasks, .. } = self.call(Request::TaskList) {
+                let v = tasks.into_iter().find(|t| t.id == id && t.sent).unwrap();
+                if ok(&v) {
+                    println!("{what}");
+                    return v;
+                }
+                last = Some(v);
+            }
+            sleep(Duration::from_millis(200));
+        }
+        panic!("没等到「{what}」：{:?}", last.map(|v| (v.state, v.now, v.lost, v.auto)));
+    }
+
+    fn cancel(&self, id: &str) {
+        let r = self.call(Request::TaskCancel { id: id.into(), from_session: None });
+        assert!(matches!(r, Response::Task(_)), "{r:?}");
+    }
+
+    fn sessions(&self) -> usize {
+        match self.call(Request::List) {
+            Response::Sessions(s) => s.len(),
+            other => panic!("{other:?}"),
+        }
+    }
+
+    fn live_sessions(&self) -> usize {
+        match self.call(Request::List) {
+            Response::Sessions(s) => {
+                s.iter().filter(|s| s.state != dct::session::SessionState::Stopped).count()
+            }
+            other => panic!("{other:?}"),
+        }
+    }
+
+    fn news(&self) -> Vec<String> {
+        match self.call(Request::TaskNews) {
+            Response::TaskNews(v) => v,
+            other => panic!("{other:?}"),
+        }
+    }
+}
+
+/// 两台进了同一组的电脑，项目 `proj` 只在 B 上有。B 的开关还关着。
+#[cfg(unix)]
+struct Two {
+    a: Pc,
+    b: Pc,
+    log: Arc<Mutex<String>>,
+    _relay: ChildGuard,
+    _keys: tempfile::TempDir,
+}
+
+#[cfg(unix)]
+fn two_pcs() -> Two {
+    let srv = build_srv();
+    let keys = tempfile::tempdir().unwrap();
+    srv_ok(&srv, &["token", "keygen", "--out", &keys.path().display().to_string()]);
+    let (relay_guard, relay, relay_log) = start_relay(&srv, &keys.path().join("issuer.pub"));
+    let (gateway, _) = start_gateway(srv.clone(), keys.path().join("issuer.key"));
+    let a = Pc::new("电脑A", &gateway, &relay);
+    let b = Pc::new("电脑B", &gateway, &relay);
+    for pc in [&a, &b] {
+        pc.call(Request::SetSecret { profile: "dc".into(), value: "sk-e2e".into() });
+    }
+    a.call(Request::MeshLogin);
+    let Response::MeshInvite(invite) = a.call(Request::MeshInvite) else { panic!() };
+    wait_until("B 进组", Duration::from_secs(30), || {
+        let r = b.call(Request::MeshJoin { code: invite.code.clone(), name: String::new() });
+        matches!(r, Response::Mesh(_)).then_some(())
+    });
+
+    // 项目只在 B 上有。
+    let repo = b.home.path().join("proj");
+    std::fs::create_dir(&repo).unwrap();
+    for args in [
+        &["init", "-q"][..],
+        &[
+            "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q",
+            "--allow-empty", "-m", "x",
+        ],
+    ] {
+        assert!(Command::new("git").args(args).current_dir(&repo).status().unwrap().success());
+    }
+    b.call(Request::PinProject { dir: repo.display().to_string() });
+    Two { a, b, log: relay_log, _relay: relay_guard, _keys: keys }
+}
+
+/// 停下来却不交：提醒一次，还是没动静就说「停下了没回报」，不当成完成。真的要
+/// 等十分钟（闲五分钟、提醒、再闲五分钟）。
+#[test]
+#[ignore]
+#[cfg(unix)]
+fn a_session_that_stops_without_handing_in_is_reported_as_such() {
+    let Two { a, b, log: _log, _relay, _keys } = two_pcs();
+    b.call(Request::RemoteControl { set: Some(true) });
+    let t = a.task("QUIET");
+    let v = a.until("停下了没回报", &t.id, |t| t.now == Some(TaskNow::Quiet));
+    assert_eq!(v.state, TaskState::Delivered);
+    sleep(Duration::from_secs(2));
+    let news = a.news();
+    assert!(news.iter().any(|n| n.contains(&t.id) && !n.contains("派给了")), "{news:?}");
+}
+
+/// 自动派活的全程：开关关着不派 → 完成 → 要你回答、同项目排队 → 派出来的会话
+/// 不能再派 → 派活的关着时交活 → 做活的掉线又回来。要跑好几分钟：一分钟看一次
+/// 的那几样没有为了测试另开快档。「停下了没回报」要闲十分钟，单独一条测。
+#[test]
+#[ignore]
+#[cfg(unix)]
+fn a_task_finds_a_computer_and_survives_both_sides_going_away() {
+    let Two { mut a, mut b, log: relay_log, _relay, _keys } = two_pcs();
+
+    // 开关默认关着：不绕过。
+    let v = a.task("FINISH");
+    assert_eq!(v.state, TaskState::Failed(TaskFail::NoComputer));
+    let why = v.auto.unwrap().why;
+    assert!(why.contains(&("电脑B".into(), Why::SwitchOff)), "{why:?}");
+    assert!(why.contains(&("电脑A".into(), Why::NoProject)), "{why:?}");
+    assert_eq!(b.sessions(), 0);
+    b.call(Request::RemoteControl { set: Some(true) });
+    sleep(Duration::from_secs(2));
+    a.news();
+
+    // 完成。
+    let v = a.task("FINISH canary-4711");
+    assert_eq!(v.state, TaskState::Queued, "{:?}", v.auto);
+    let v = a.until("完成", &v.id, |t| t.state == TaskState::Done);
+    assert_eq!(v.result.as_deref(), Some("测试都过了"));
+    sleep(Duration::from_secs(2));
+    let news = a.news();
+    let about = |s: &str| news.iter().filter(|t| t.contains(&v.id) && t.contains(s)).count();
+    assert_eq!((about("派给了"), about("测试都过了")), (1, 1), "{news:?}");
+    assert!(a.news().is_empty());
+
+    // 要你回答；同一个项目的下一个排队，停掉前一个就轮到它。它想再派，派不了。
+    let ask = a.task("ASK");
+    a.until("要你回答", &ask.id, |t| t.now == Some(TaskNow::NeedsYou));
+    let nested = a.task("NESTED");
+    assert_eq!(nested.state, TaskState::Waiting, "{:?}", nested.auto);
+    a.cancel(&ask.id);
+    a.until("排队的轮到了", &nested.id, |t| t.state == TaskState::Done);
+    let said = std::fs::read_to_string(b.home.path().join("nested.txt")).unwrap();
+    let no = ["不能再派任务", "cannot send out more tasks"];
+    assert!(no.iter().any(|n| said.contains(n)), "{said}");
+
+    // A 关着的时候 B 做完了：A 回来照样收得到，只说一次。
+    let before = b.sessions();
+    let later = a.task("LATER");
+    a.until("在做", &later.id, |t| t.now == Some(TaskNow::Working));
+    sleep(Duration::from_secs(2));
+    a.news();
+    a.kill();
+    std::fs::write(b.home.path().join("go"), "").unwrap();
+    sleep(Duration::from_secs(3));
+    a.start();
+    let v = a.until("重启后收到结果", &later.id, |t| t.state == TaskState::Done);
+    assert_eq!(v.result.as_deref(), Some("晚到的结果"));
+    sleep(Duration::from_secs(2));
+    assert_eq!(a.news().len(), 1);
+    assert_eq!(b.sessions(), before + 1, "没有开第二个会话");
+
+    // B 掉线：只标出来；回来之后接着跟，不多开一个。
+    std::fs::remove_file(b.home.path().join("go")).unwrap();
+    let lost = a.task("LATER");
+    a.until("又在做", &lost.id, |t| t.now == Some(TaskNow::Working));
+    let before = b.live_sessions();
+    b.kill();
+    a.until("联系不上", &lost.id, |t| t.lost);
+    b.start();
+    a.until("又联系上了", &lost.id, |t| !t.lost);
+    wait_until("B 的会话接回来", Duration::from_secs(60), || {
+        (b.live_sessions() >= before).then_some(())
+    });
+    assert_eq!(b.live_sessions(), before);
+
+    let log = relay_log.lock().unwrap().clone();
+    assert!(!log.contains("canary-4711"), "中转看不到正文：{log}");
+}
````


- [ ] **Step 2: run them by name, they do not run by themselves.** `cargo test --test mesh_e2e -- --ignored --nocapture`. Three tests pass, the branch's own round trip among them. If one fails, fix the code of the task it belongs to, not the test.
- [ ] **Step 3: run everything.**
  - `cargo test --workspace --locked`
  - `cargo +1.99.0 clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo check --workspace --tests --target x86_64-pc-windows-msvc`
  - in `vscode/`: `npm ci && npm test && npm run typecheck`
- [ ] **Step 4: commit.** `git commit -am "test(mesh): dispatch end to end, with both sides going away"`

## Task 7: Two real computers (ask the user first)

**Do not start this task without the user's go-ahead.** It installs a new dct on two computers, restarts both, and needs the switch turned on by hand on the second one. Nobody has run the branch on two computers yet, so it is checked here too.

- [ ] **Step 1: ask.** Say which two computers, that both will restart dct, and that the user must turn on "允许我的其他电脑操作这台" on the second while sitting at it.
- [ ] **Step 2: the branch's form.** From the first: `dct task <computer>/<session> "建一个文件 hello.txt，写上 hi"`. The session runs `dct done`, and the result returns to the first computer.
- [ ] **Step 3: fresh numbers.** `dct peers` shows load figures that match `uptime` on each computer.
- [ ] **Step 4: switch off.** With the switch still off, `dct task "…" -p <project> --on <second>` fails and says so.
- [ ] **Step 5: the spec's acceptance.** With the switch on, `dct task "跑一遍测试，告诉我几个通过" -p dc-terminal --os linux` lands on the Linux computer. The board says so, and says when it is done; Telegram too if set up. `dct tasks` shows the same.
- [ ] **Step 6: a first-run screen.** Use a folder that agent has never opened on the second computer. The task becomes 要你回答, and nothing is typed into the trust screen. After the user accepts it, the text goes in once.
- [ ] **Step 7: claude's input marker.** Confirm on the real screen that claude's `ready_pattern` is visible in a new session. It was taken from the existing idle pattern and not seen live; codex's was. If it does not match, tasks given to claude stay at 要你回答: correct `profiles/claude.toml`.

## Done when

All commands in Task 6 pass, including the ignored tests, and the user has seen Task 7 work.
