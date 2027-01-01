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

/// 上一件活时丢过的那台回来了：下一件刚交到它手上，不能马上又说联系不上。
#[test]
fn a_computer_that_answers_is_no_longer_lost() {
    let l = lab();
    let t = go(&l, "x");
    l.online(&l.b, false);
    let mut asked = 0;
    for _ in 0..3 {
        l.pass(60);
        place_tick(&l.a, &l.na, &mut asked);
    }
    assert!(a_view(&l, &t.id).lost);
    l.a.lock().unwrap().task_cancel(&t.id, None).unwrap();
    l.online(&l.b, true);
    run(&l);
    let next = go(&l, "y");
    assert_eq!(next.state, TaskState::Queued);
    assert!(!next.lost);
    // 它自己来报信也算有回音。
    let b_ep = l.b.lock().unwrap().endpoint().to_string();
    l.a.lock().unwrap().missed.insert(b_ep, LOST_AFTER);
    run(&l);
    assert!(!a_view(&l, &next.id).lost);
}

/// 别的电脑报来的名字要存、要显示：先洗、先截短。
#[test]
fn what_another_computer_says_is_cleaned_and_bounded() {
    let dirty = format!("cl\u{1b}[31m\u{202e}{}", "x".repeat(5000));
    let o = clean_offer(Offer {
        os: dirty.clone(),
        agents: vec![AgentOffer { name: dirty.clone(), signed_in: None }; 5000],
        last_agent: Some(dirty.clone()),
        machine: MachineLoad { mem_free_percent: Some(250), ..Default::default() },
        ..Default::default()
    });
    assert_eq!(o.agents.len(), deliver::MAX_LOAD_LIST);
    assert_eq!(o.last_agent.as_ref(), Some(&o.agents[0].name), "洗完还对得上");
    assert_eq!(o.machine.mem_free_percent, Some(100));
    let fine = |s: &str| s.chars().count() <= 200 && !s.contains(['\u{1b}', '\u{202e}']);
    assert!(fine(&o.os) && fine(&o.agents[0].name), "{:?}", o.agents[0].name);
    let why = tidy_refusal(TaskRefusal::Cannot(Why::NoAgent(dirty)));
    assert!(matches!(&why, TaskRefusal::Cannot(Why::NoAgent(a)) if fine(a)), "{why:?}");
}

/// 收下之后磁盘写不了：会话只开一个，能写了接着往下走。
#[test]
fn a_full_disk_after_accepting_opens_only_one_session() {
    let l = lab();
    let t = go(&l, "x");
    let tmp = l.dir.path().join("2").join("tasks.json.tmp");
    std::fs::create_dir(&tmp).unwrap();
    for _ in 0..3 {
        open_tick(&l.b);
        tick(&l.b);
    }
    assert_eq!(opened(&l), 1);
    std::fs::remove_dir(&tmp).unwrap();
    run(&l);
    assert_eq!(opened(&l), 1);
    assert_eq!(a_view(&l, &t.id).peer, "B/#100");

    // 开不起来也一样：只试一次，原因留到能写的时候。
    l.b.lock().unwrap().task_cancel(&t.id, None).unwrap_err();
    l.a.lock().unwrap().task_cancel(&t.id, None).unwrap();
    run(&l);
    let t = go(&l, "y");
    std::fs::create_dir(&tmp).unwrap();
    *l.ib.fail.lock().unwrap() = Some(Err("没装".into()));
    open_tick(&l.b);
    *l.ib.fail.lock().unwrap() = None;
    open_tick(&l.b);
    assert_eq!(opened(&l), 1);
    std::fs::remove_dir(&tmp).unwrap();
    run(&l);
    assert_eq!(a_view(&l, &t.id).result.as_deref(), Some("没装"));
}

/// 会话开好了、话还没送进去，开关关了：不送，开出来的会话也停掉。
#[test]
fn turning_the_switch_off_before_the_text_goes_in_stops_it() {
    let l = lab();
    let t = go(&l, "x");
    run(&l);
    switch(&l, false);
    box_up(&l, 100);
    run(&l);
    assert!(texts(&l.ib).is_empty());
    assert_eq!(a_view(&l, &t.id).state, TaskState::Failed(TaskFail::NotOpened));
    assert_eq!(*l.ib.stopped.lock().unwrap(), [100]);

    // 挑好了、正要敲的那一刻关的，也不送。
    switch(&l, true);
    let t = go(&l, "y");
    run(&l);
    let (n, store) = (AtomicUsize::new(0), l.dir.path().join("2"));
    *l.ib.on_at_input.lock().unwrap() = Some(Arc::new(move |_| {
        if n.fetch_add(1, SeqCst) == 1 {
            Store::at(store.clone()).set_remote_control(false).unwrap();
        }
        true
    }));
    run(&l);
    assert!(texts(&l.ib).is_empty());
    assert_eq!(a_view(&l, &t.id).state, TaskState::Failed(TaskFail::NotOpened));
}

/// 开关关了之后，催活那一句也不往里送。
#[test]
fn no_reminder_is_typed_once_the_switch_is_off() {
    let l = lab();
    go(&l, "x");
    run(&l);
    box_up(&l, 100);
    run(&l);
    assert_eq!(texts(&l.ib).len(), 1);
    switch(&l, false);
    l.ib.set_state(100, SessionState::Idle);
    wait(&l, 420);
    assert_eq!(texts(&l.ib).len(), 1);
}

/// 挑的时候输入框还在，正要敲时换成了信任文件夹的画面：不敲，等它回来敲一次。
#[test]
fn the_input_box_is_checked_again_right_before_typing() {
    let l = lab();
    let t = go(&l, "x");
    run(&l);
    let n = AtomicUsize::new(0);
    *l.ib.on_at_input.lock().unwrap() = Some(Arc::new(move |_| n.fetch_add(1, SeqCst) == 0));
    run(&l);
    assert!(texts(&l.ib).is_empty());
    assert_eq!(a_view(&l, &t.id).state, TaskState::Queued);
    *l.ib.on_at_input.lock().unwrap() = None;
    box_up(&l, 100);
    run(&l);
    assert_eq!(texts(&l.ib).len(), 1);
}

/// 收下之后、开之前，派活的电脑被移出组：不开。
#[test]
fn a_computer_removed_before_opening_gets_no_session() {
    let l = lab();
    go(&l, "x");
    let a = l.a.lock().unwrap().endpoint().to_string();
    l.b.lock().unwrap().roster.as_mut().unwrap().roster.members.retain(|m| m.endpoint != a);
    run(&l);
    assert_eq!(opened(&l), 0);
}

/// 停会话认的是身上的 key，不是编号；敲字也一样。
#[test]
fn a_reused_number_is_neither_stopped_nor_typed_into() {
    let l = lab();
    let t = go(&l, "x");
    run(&l);
    l.ib.tagged.lock().unwrap().clear();
    box_up(&l, 100);
    run(&l);
    assert!(texts(&l.ib).is_empty(), "这个编号现在是别人的会话");
    assert_eq!(a_view(&l, &t.id).state, TaskState::Failed(TaskFail::SessionClosed));
    // 停的那一刻编号已经换了人。
    l.b.lock().unwrap().tasks.received[0].tell_cancel = true;
    open_tick(&l.b);
    assert!(l.ib.stopped.lock().unwrap().is_empty());
}

/// 任务结束了，就告诉会话那边：用户接着用它的话，通知照常。
#[test]
fn a_finished_tasks_session_gets_its_notices_back() {
    let l = lab();
    let t = go(&l, "x");
    run(&l);
    box_up(&l, 100);
    run(&l);
    assert!(l.ib.over.lock().unwrap().is_empty());
    l.b.lock().unwrap().task_done(&t.id, "ok", false, Some(100)).unwrap();
    run(&l);
    assert!(l.ib.over.lock().unwrap().contains(&100));
}

/// 找项目文件夹要看磁盘（断了的网络盘能卡很久），看屏幕也慢：都不攥着锁。
#[test]
fn slow_questions_are_asked_without_the_lock() {
    let l = lab();
    l.ia.projects.lock().unwrap().push("/w/proj".into());
    let held = Arc::new(AtomicUsize::new(0));
    for (m, i) in [(&l.a, &l.ia), (&l.b, &l.ib)] {
        let (m, h) = (m.clone(), held.clone());
        let look = move || {
            if m.try_lock().is_err() {
                h.fetch_add(1, SeqCst);
            }
        };
        let look2 = look.clone();
        *i.on_find.lock().unwrap() = Some(Arc::new(look));
        *i.on_at_input.lock().unwrap() = Some(Arc::new(move |_| {
            look2();
            true
        }));
    }
    for on in ["A", "B"] {
        let need = Need { on: Some(on.into()), ..Need::default() };
        create(&l.a, &l.na, "x", "proj", need, 7200, None).unwrap();
        run(&l);
    }
    assert_eq!((texts(&l.ia).len(), texts(&l.ib).len()), (1, 1));
    assert_eq!(held.load(SeqCst), 0);
}

/// 派了一个多星期的活，现在才取消：照样要告诉做活的那台。
#[test]
fn cancelling_an_old_task_still_reaches_the_other_computer() {
    let l = lab();
    let t = go(&l, "x");
    run(&l);
    box_up(&l, 100);
    run(&l);
    l.pass(8 * 24 * 3600);
    l.online(&l.b, false);
    l.a.lock().unwrap().task_cancel(&t.id, None).unwrap();
    run(&l);
    l.online(&l.b, true);
    run(&l);
    assert_eq!(*l.ib.stopped.lock().unwrap(), [100]);
}
