use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::prelude::*;
use ratatui::widgets::{Block, Borders, Clear, List, ListState, Paragraph};
use std::path::Path;

use crate::i18n::{text, Key, Lang};
use crate::proto::{MouseForward, MouseForwardKind, Request};
use crate::session::{ScrollBy, ScrollState, SessionInfo};
use crate::settings::{save_bar_theme, settings_path_for_socket};

use super::app::App;
use super::key_to_input;
use super::view::{ThemePick, View};
use super::widgets::{display_width, screen_to_lines, short_path, truncate, Msg};
use super::{danger, move_sel_n, BarTheme};

/// 滚轮一格滚几行。3 是终端惯例，改了会跟用户在别处（浏览器、编辑器）的
/// 肌肉记忆打架。
pub(crate) const WHEEL_ROWS: i32 = 3;

/// 一次滚轮/翻页该做什么。纯函数，好测。
pub(crate) enum ScrollAction {
    /// 转发给 agent，dct 自己不处理。
    Forward,
    /// dct 自己滚这么多行；正数往上（看历史），负数往下。
    Scroll(i32),
    /// 什么都不做——没有历史可滚，滚了也白滚。
    Ignore,
}

/// 谁拿这一格滚轮。
///
/// 判据是「agent 有没有开鼠标上报」，不是「它在不在备用屏」——实测下来
/// Claude Code 备用屏 + 全套鼠标，codex 内联 + 完全不要鼠标，两个真实
/// agent 在这两个维度上正好相反。按鼠标分流恰好把两边都送到握着内容的
/// 那一方：Claude Code 自己管视口，codex 的历史在 dct 缓冲里。
///
/// 鼠标捕获的开关在 `mod.rs::wants_mouse_capture`：agent 订阅了鼠标，或者
/// 它是内联的（历史在 dct 缓冲里），dct 就抓鼠标，滚轮走到这里——前者
/// `Forward`，后者 `Scroll`。只有「备用屏 + 不要鼠标」不抓，滚轮由终端转成
/// 方向键直接送给那个程序，不经过这个函数。
pub(crate) fn wheel_action(st: &ScrollState, up: bool) -> ScrollAction {
    if st.agent_owns {
        return ScrollAction::Forward;
    }
    if st.max == 0 {
        return ScrollAction::Ignore;
    }
    ScrollAction::Scroll(if up { WHEEL_ROWS } else { -WHEEL_ROWS })
}

/// 翻页键归谁。`None` = 不归 dct 管，让它落到普通按键路径送给 agent。
///
/// `End` 用 `Scroll(-i32::MAX)` 而不是单独一个 `Bottom` 分支：`ScrollBy::Rows`
/// 在守护进程侧是 `saturating_sub` 之后再钳到 `[0, max]`，结果跟
/// `ScrollBy::Bottom` 完全一样，多一个分支只是多一处要测的东西。
pub(crate) fn key_scroll(st: &ScrollState, key: &KeyEvent, page: u16) -> Option<ScrollAction> {
    // `End` 先于 `agent_owns` 的挡板被判定：`agent_owns` 是每帧从活的 parser
    // 上读出来的即时属性，不是某个 agent 固定的性格——一个命令跑完、起了个
    // 会用鼠标的 pager/TUI，`agent_owns` 说变就变，而 `offset` 不会跟着自动
    // 归零。用户在 dct 自己滚的历史（`offset > 0`）就是 dct 自己欠下的账，
    // 不管此刻鼠标归谁，回到底部这件事永远该由 dct 来兑现——底栏那句提示
    // 敢说「按 End 回到底部」，`End` 就必须真的管用，不然用户会被自己屏幕
    // 上唯一给的指令坑在原地。`offset == 0` 时才轮到下面 `agent_owns` 的
    // 挡板：这时候没什么可回的，`End` 才该按它平时的意思（比如编辑器的
    // 「跳到行尾」）转发给 agent。
    if key.code == KeyCode::End && st.offset > 0 {
        return Some(ScrollAction::Scroll(-i32::MAX));
    }
    if st.agent_owns {
        return None;
    }
    // 一屏减 2 行：留两行重叠，翻页之后还能看到上一屏的尾巴，不然读长输出时
    // 每翻一页都要重新找位置。窗口太小时至少滚 1 行，不能算出 0 或负数。
    let step = i32::from(page).saturating_sub(2).max(1);
    match key.code {
        // 没有历史可翻时 PageUp/PageDown 也该放行给 agent，不能在这儿吃掉
        // 变成死键——跟 `wheel_action` 的 `max == 0` 判据是同一条路由规则，
        // 两个入口对同一个问题必须给同一个答案。一个刚建的、还没吐出一屏
        // 内容的 inline agent 正是这种情况：PageUp 对它来说是普通的编辑键。
        KeyCode::PageUp | KeyCode::PageDown if st.max == 0 => None,
        KeyCode::PageUp => Some(ScrollAction::Scroll(step)),
        KeyCode::PageDown => Some(ScrollAction::Scroll(-step)),
        _ => None,
    }
}

/// 底栏那一句滚动提示。`None` = 不显示，让位给平时的按键表。
pub(crate) fn scroll_hint(st: &ScrollState, lang: Lang) -> Option<String> {
    if st.offset > 0 && st.new_lines > 0 {
        return Some(crate::i18n::msg::scroll_new_lines_below(lang, st.new_lines));
    }
    if st.offset > 0 {
        return Some(crate::i18n::msg::scrolled_up(lang, st.offset));
    }
    // agent 自己占着画面又不收鼠标：谁都滚不了。装死的话用户会以为
    // 滚轮坏了，一直试。
    if !st.agent_owns && st.alt_screen {
        return Some(crate::i18n::msg::agent_owns_the_screen(lang));
    }
    None
}

/// **这个函数里永远不要 `continue`。** 它是从主循环的 `match` 里抽出来的，
/// 循环末尾还有一段清理陈旧 `message` 的逻辑；早年这些代码还在循环体里时，
/// 一个 `continue` 跳过了它，一句普通的「已切到 X」盖掉了屏幕上唯一告诉
/// 用户怎么退出的行（`e0ba1ec`）。现在它是函数，`return` 是安全的，
/// 但如果哪天又被内联回循环里，这条约束就会重新生效。
pub(crate) fn handle_key(app: &mut App, key: KeyEvent) -> Result<()> {
    let View::Attached(id) = app.view.clone() else {
        return Ok(());
    };
    // 配色浮层开着的时候键盘整个归它，**在翻译成终端字节之前就拦下来**——
    // 底下那一屏还是 `View::Attached`，不在这儿拦的话方向键会照常送进
    // agent（Claude Code 的历史记录会跟着上下翻），试穿一次配色顺带把
    // 它的输入框搅一遍。
    if let Some(pick) = app.theme_pick.take() {
        handle_theme_pick_key(app, key, pick);
        return Ok(());
    }
    // F2 是唯一被 dct 吃掉的键，其余一律 key_to_input 翻译成终端字节
    // 送进去——方向键、退格、Tab、Ctrl 组合都要能用，否则在 Claude Code
    // 里连打错字都退不了格。Esc 必须还给 agent——Claude Code 靠它
    // 取消/清空/关弹窗（底部那句 "Esc to cancel"）；Ctrl+B 也必须还回去，
    // 那是 Claude Code 的「转后台」。逆转键挑 F2 是因为没有 CLI agent
    // 在用它，不必搞双击透传那种隐形状态。
    if key.code == KeyCode::F(2) {
        app.view = super::home_view(app);
        app.need_sessions = true;
    } else if app.attach_only.is_some() && super::grid::session_jump(&key).is_some() {
        // `dct attach`：一个终端标签就是一个会话。跳到别的会话，标签上写的
        // 和里面贴着的就对不上了；换会话交给开这个标签的那一边（VS Code 的列表）。
        app.message = crate::i18n::msg::switch_sessions_elsewhere(app.lang).into();
    } else if let Some(dir) = super::grid::session_jump(&key) {
        // F3 = 直接切到下一个在跑的会话，不用先退回看板；Shift/Ctrl+F3 和
        // F8 = 上一个（修饰键规则见 `grid::session_jump`）。选 F 键沿用
        // F2 的理由：没有 CLI agent 用 F 功能键，偷它不踩任何人。
        // 按**看板上的顺序**（项目、id）轮转，不是守护进程返回的顺序——
        // 用户眼睛里的顺序就是看板那一份。已停止的会话留在这份列表里：
        // `next_running`/`prev_running` 自己会跳过它们，而正贴着的这一个必须
        // 在列表里，否则轮转的起点就落空了（从一个已停止的会话按键会一动不动）。
        let board: Vec<SessionInfo> = app
            .groups
            .iter()
            .flat_map(|g| g.sessions.iter().cloned())
            .collect();
        let target = if dir == super::grid::Dir::Left {
            super::grid::prev_running(&board, id)
        } else {
            super::grid::next_running(&board, id)
        };
        match target {
            Some(next) => {
                // 光标必须跟着人走。F3 会跨过项目边界（那是用户按的键，
                // 跨得理直气壮），而分组之后**光标就是「当前项目」**——
                // 不挪它的话，按 F2 回看板时底栏还写着上一个项目、`n` 也
                // 会开在那儿，而人刚从另一个项目的会话里出来。这正是这一版
                // 要消灭的那种「屏幕和状态各说各话」。
                //
                // 跟九宫格 Enter 放大走的是同一个函数（见
                // `mod.rs::point_cursor_at_session`），两处不各写一份。
                super::point_cursor_at_session(app, next);
                super::enter_session(app, next)
            }
            None => {
                app.message =
                    crate::i18n::text(crate::i18n::Key::NoOtherRunningSession, app.lang).into()
            }
        }
    } else if key.code == KeyCode::F(4) {
        // F4 = 复制模式：临时把鼠标交还给终端，用终端自己的拖选去复制。
        // 挑 F4 沿用 F2/F3 的理由：没有 CLI agent 在用 F 功能键，偷它不踩
        // 任何人，也不用搞双击透传那种隐形状态。
        //
        // 这里只翻转状态，真正开关鼠标在主循环里统一做（见
        // `mod.rs::wants_mouse_capture`）——在这儿直接 execute! 的话，
        // 就有两处在写同一个终端状态，而它们对「现在开着没有」的记忆会分叉。
        app.copy_mode = !app.copy_mode;
    } else if key.code == KeyCode::F(5) {
        paste_image(app, id);
    } else if key.code == KeyCode::F(6) {
        // F6 = 就地挑配色。挑 F6 沿用 F2…F5 的理由：没有 CLI agent 在用
        // F 功能键，偷它不踩任何人。
        //
        // **为什么这一层要有这个键**：配色是「压在你终端上好不好看」的事，
        // 而唯一说了算的那一屏正是 agent 的画面——设置页那张列表底下是空的，
        // 选中的那一档铺在真实内容上什么样，只有退回来才知道。
        open_theme_pick(app);
    } else if let Some(action) = key_scroll(
        &app.scroll,
        &key,
        // `app.screen` 是上一次 `Screen` 响应的行数，而那个行数正是 dct
        // 最后一次通过 `Request::Resize` 告诉 agent 的高度——`screen_spans()`
        // 按 vt100 的配置尺寸返回，永远是这个数（见 `pty.rs`）。用它当
        // 「一屏多高」不需要另外在 `handle_key` 里穿一份终端尺寸进来。
        app.screen.len() as u16,
    ) {
        // PageUp/PageDown/End 在「dct 自己攥着历史」时归 dct 管，直接在这里
        // 消费掉——不落进 `key_to_input`：那条路会把它们编码成转义序列发给
        // agent，而 agent 早就把这些键的处理权交出去了（`agent_owns` 判据
        // 见 `wheel_action` 的文档），送过去只会石沉大海，翻页变成死键。
        if let ScrollAction::Scroll(n) = action {
            // 失败就静默：跟下面 `Input` 分支不同，这不是用户主动敲字符
            // 没反应会分不清是卡顿还是断连——滚动失败一次，下一帧的
            // `Screen` 探测自然会把 `connected` 标成假，断连提示走那条路。
            let _ = app.client().and_then(|c| {
                c.call(Request::Scroll {
                    id,
                    by: ScrollBy::Rows(n),
                })
            });
        }
    } else if let Some(text) = key_to_input(&key) {
        // 发送失败时不能静默吞掉——用户打字没反应会分不清是卡顿还是断连。
        // “连不上”这个视觉状态统一交给循环顶部的 List/Screen 探测去判定。
        //
        // **两种失败要分开**，以前这里只认第一种，于是第二种一个字都不显示：
        //
        // - `Err(..)`：这条连接本身出事了（写不出去、读不回来、超时），
        //   键真的没送到 → `InputNotSent`。
        // - `Ok(Response::Error(..))`：守护进程收到了、也办了，只是**顺带
        //   那件事**没办成。回车这一支就是这样：`session::send_input` 已经
        //   把回车写进 pty 了，报回来的是「这一轮快照没拍上」这个告警
        //   （约定见那边的注释）。原样报码显示，别翻译成「没送到」——它送到了。
        super::reclaim_size_on_input(app, id);
        match app
            .client()
            .and_then(|c| c.call(Request::Input { id, text }))
        {
            Err(_) => {
                app.message =
                    Msg::err(crate::i18n::text(crate::i18n::Key::InputNotSent, app.lang).into());
            }
            Ok(crate::proto::Response::Error(e)) => {
                app.message = Msg::err(crate::i18n::msg::error(app.lang, &e));
            }
            Ok(_) => {}
        }
    }
    Ok(())
}

/// F5 = 把剪贴板里的图片存成文件，再把**路径**当文字发给 agent。
///
/// **为什么不是 Ctrl+V。** 那个键根本到不了 dct：终端自己把粘贴键绑走了
/// （Windows Terminal 默认 `ctrl+v`，macOS 上是 `Cmd+V`），按下去它读一遍
/// 剪贴板，然后把里面的**文字**送进来——那条路是 `Event::Paste`，主循环
/// 已经接着了。剪贴板里是图的时候它一个字节都不送，dct 连「用户按过粘贴」
/// 都不知道，没有任何可以挂钩的事件。所以取图只能挂在一个终端不认识的键
/// 上；挑 F5 沿用 F2/F3/F4 那条理由：没有 CLI agent 在用 F 功能键，偷它不
/// 踩任何人，而且它现在本来就是个死键（`key_to_input` 不翻译功能键）。
///
/// 送路径而不是别的：终端这根管子只过字节，图片过不去；而 agent 拿到一条
/// 路径就能自己去读那张图——Claude Code、codex 都是这么用的。
fn paste_image(app: &mut App, id: u32) {
    use crate::clipboard::Pasted;
    // 别的电脑上的会话：存下来的图在这台电脑上，送过去的路径对方读不到。
    // 先问，别白存一张图。
    if app.client().is_ok_and(|c| c.check_image_paste(id).is_err()) {
        app.message = crate::i18n::text(crate::i18n::Key::RemotePasteTextOnly, app.lang).into();
        return;
    }
    match crate::clipboard::image_to_file() {
        Ok(Pasted::Image(path)) => {
            super::reclaim_size_on_input(app, id);
            let text = path_as_input(&path);
            // 失败的处理跟下面手打字符那条完全一样，理由也一样：静默吞掉
            // 的话，用户分不清是「dct 没读到图」还是「发出去了但 agent 卡着」。
            if app
                .client()
                .and_then(|c| c.call(Request::Input { id, text }))
                .is_err()
            {
                app.message =
                    Msg::err(crate::i18n::text(crate::i18n::Key::InputNotSent, app.lang).into());
            }
        }
        // 剪贴板里是文字、是空的，都走这一条，而且**不是红字**：用户按了
        // 一个键、什么都没发生，他需要的只是一句「这里没有图」。
        Ok(Pasted::NoImage) => {
            app.message = crate::i18n::text(crate::i18n::Key::NoImageInClipboard, app.lang).into()
        }
        // **这一句跟上面那句不能合并**，虽然它们看上去都是「什么都没发生」。
        // 上面那句说的是剪贴板，这一句说的是这个环境——合并的话，Linux 和
        // 容器里的用户会被告知「你没复制图片」，而他明明复制了。
        // 同样不是红字：他没做错任何事。
        Ok(Pasted::Unsupported) => {
            app.message =
                crate::i18n::text(crate::i18n::Key::ImagePasteUnsupportedHere, app.lang).into()
        }
        Err(e) => {
            app.message = Msg::err(
                e.downcast_ref::<crate::proto::CodedError>()
                    .map(|c| crate::i18n::msg::error(app.lang, &c.0))
                    .unwrap_or_else(|| e.to_string()),
            )
        }
    }
}

/// 一条路径怎么写进 agent 的输入框。
///
/// 带空格就加双引号：用户名里有空格的机器上，临时目录就是
/// `C:\Users\Li Ming\AppData\Local\Temp\dct-pastes\...`，不加引号的话 agent
/// 只会看到半条路径，然后报一个「文件不存在」——而那半条路径看上去还挺
/// 像样，用户很难反应过来问题出在空格上。
///
/// 尾巴上留一个空格：粘完图接着打字是常态（「这张图里的按钮为什么……」），
/// 没有它两段会黏成一个词。
pub(crate) fn path_as_input(p: &Path) -> String {
    let s = p.to_string_lossy();
    if s.contains(' ') {
        format!("\"{s}\" ")
    } else {
        format!("{s} ")
    }
}

/// 打开配色浮层，光标落在当前这一档上（跟设置页里那条子列表同一个约定）。
fn open_theme_pick(app: &mut App) {
    let mut state = ListState::default();
    state.select(Some(
        BarTheme::all()
            .iter()
            .position(|t| *t == app.bar)
            .unwrap_or(0),
    ));
    app.theme_pick = Some(ThemePick {
        state,
        prev: app.bar,
    });
}

/// 浮层开着时的键。**其余的键一律吃掉**，不往 agent 转发也不落回下面那一层：
/// 浮层是模态的，而这一层能按的三个键（↑↓ / Enter / Esc）底栏都写着。
///
/// 调用方已经 `take()` 走了浮层状态，所以每一条不关窗的路都要把它放回去。
///
/// **`Esc` 要把配色还原**：方向键是当场生效的（试穿的全部意义就在这儿），
/// 不还原的话「取消」跟「确定」在屏幕上一模一样，只有下次开 dct 才看得出
/// 区别——那是最坏的一种：错得安静，还隔了一次启动。
fn handle_theme_pick_key(app: &mut App, key: KeyEvent, mut pick: ThemePick) {
    match key.code {
        KeyCode::Down | KeyCode::Up => {
            let d = if key.code == KeyCode::Down { 1 } else { -1 };
            move_sel_n(&mut pick.state, BarTheme::all().len(), d);
            if let Some(t) = pick.state.selected().and_then(|i| BarTheme::all().get(i)) {
                app.bar = *t;
            }
            app.theme_pick = Some(pick);
        }
        KeyCode::Enter => {
            // 落盘的是 `app.bar`——方向键早就把它换成选中的那一档了，
            // 再从 `state` 里取一遍下标只会多一处能对不上的地方。
            //
            // 写盘失败要说话：这是这条路上唯一一件「屏幕上看不出来」的事
            // （配色当场就变了，变的却只是这一次运行）。
            if let Err(e) = save_bar_theme(&settings_path_for_socket(&app.socket), app.bar) {
                app.message = Msg::err(format!("{e}"));
            }
            app.theme_pick = None;
        }
        // F6 再按一下 = 关窗，跟 `Esc` 同义（也还原）：用同一个键开和关是
        // 用户对浮层的既有预期（`?` 浮层也是这样），而「关窗」在这一层就是
        // 「不买」——真要买有 Enter，底栏写着。
        KeyCode::Esc | KeyCode::F(6) => {
            app.bar = pick.prev;
            app.theme_pick = None;
        }
        _ => app.theme_pick = Some(pick),
    }
}

/// 配色浮层：贴在会话画面右上角的一小块列表。
///
/// **贴右上角，不是屏幕正中**：正中盖住的是 agent 正在写的那一段，而这一层
/// 的用途恰恰是「看看这个配色压在真实内容上什么样」——把要看的东西盖掉，
/// 这个浮层就白开了。右上角是 CLI agent 画面上最常空着的一块。
///
/// 窄到放不下就**压着尺寸画**，不是不画：不画的话按 F6 会变成「键盘没了
/// 反应、屏幕上什么都没有」——一个出不去也看不见的模式，正是 `copy_mode`
/// 那条注释警惕的东西。挤一点的列表照样能看、Esc 照样出得去。
fn draw_theme_pick(f: &mut Frame, area: Rect, app: &App, pick: &ThemePick) {
    let items = super::settings_view::theme_items(app.lang, app.bar);
    let title = text(Key::BarTheme, app.lang);
    // 宽度按最长那一行算，不写死：配色档的名字是翻译过的，中英文宽度不一样，
    // 写死的那个数总有一种语言会被截掉半个字。`highlight_symbol` 的两列
    // （画在每一行最前面）和左右两列边框也要算进去。
    let want = (super::settings_view::theme_items_width(app.lang) + 2 + 2)
        .max(display_width(title) + 2) as u16;
    let w = want.min(area.width);
    let h = (BarTheme::all().len() as u16 + 2).min(area.height);
    let rect = Rect {
        x: area.x + area.width.saturating_sub(w),
        y: area.y,
        width: w,
        height: h,
    };
    // 先擦干净：底下是 agent 的画面，不擦的话半透出来的字会跟列表叠在一起。
    f.render_widget(Clear, rect);
    let mut state = pick.state.clone();
    f.render_stateful_widget(
        List::new(items)
            .block(Block::default().borders(Borders::ALL).title(title))
            .highlight_symbol("▶ "),
        rect,
        &mut state,
    );
}

/// 这一帧真实终端的光标该按在哪，`None` = 这一帧不画。
///
/// 三件事汇到这一个函数里，而不是散在两个画法分支各写一遍：
///
/// 1. **agent 自己关了光标**（`?25l`）就不画。干活中的 agent 基本都关着它
///    （Claude Code 画那个转圈的时候就是），而 `screen_cursor` 那个坐标仍然
///    跟着它每一次重绘满屏乱跑——照着画就是一个在屏幕上到处蹦的方块，而且
///    那个方块不是 agent 画的，是 dct 自己按上去的。
/// 2. **配色浮层开着**时不画：键盘这时候归浮层（`handle_theme_pick_key`），
///    agent 画面里那个坐标已经不回答「我打的字会落在哪」了，而那正是这个
///    光标存在的全部理由。
/// 3. 算出来的位置越出内容区就不画。
fn cursor_at(app: &App, inner: Rect) -> Option<(u16, u16)> {
    if app.screen_cursor_hidden || app.theme_pick.is_some() {
        return None;
    }
    let (row, col) = app.screen_cursor;
    let x = inner.x + col;
    let y = inner.y + row;
    (x < inner.x + inner.width && y < inner.y + inner.height).then_some((x, y))
}

pub(crate) fn draw(f: &mut Frame, area: Rect, app: &mut App) {
    let View::Attached(id) = &app.view else {
        return;
    };
    let id = *id;
    // 断连时用红色边框给出明确的视觉提示：界面上的数据是上一次成功请求
    // 留下的陈旧快照，不代表守护进程现在的真实状态。
    let border_style = if app.connected {
        Style::default()
    } else {
        danger()
    };
    // 标题显示用户当初指定的项目目录，不是内部的 worktree 路径——
    // 给用户看 .git/dct-worktrees/s2 只会让他不知道自己在哪。
    //
    // 有名字就把它接在项目后面。**不动 `session_title` 的签名**：那两条
    // i18n 词条已经被宽度测试盯着，往里加参数等于要同时改两种语言的
    // 句式；接在 `project` 后面是纯拼接，句式不动。
    let here = app
        .sessions
        .iter()
        .find(|s| s.id == id)
        .map(|s| {
            // 别的电脑上的会话：路径前面带上电脑名——那条路径在这台电脑上
            // 不存在，不说是哪台的，用户会以为自己在本机。
            let project = match &s.machine {
                Some(m) => format!("{m}:{}", s.dir),
                None => short_path(&s.dir),
            };
            // 断连时这一行的预算全部让给警告和退路：`session_title_disconnected`
            // 已经比连上时多出一整句「连接已断开，画面可能过期」，名字这时候
            // 是这一行里最不要紧的东西——用户正盯着这个会话看，早就知道自己
            // 在哪个会话里。断连状态下名字不裁到能放心的宽度、直接不画，
            // 才保得住尾巴那句「F2 返回看板」——那是这一屏唯一说得出怎么
            // 离开的地方，而断连恰恰是用户最想找到这条退路的时候。这个分支
            // 不去凑断连标题本来就超宽的那笔账（连字段都没有 tag 时它已经
            // 接近 106 列），那是另一件事；这里只保证这个功能不再往里加。
            if s.tag.is_empty() || !app.connected {
                project
            } else {
                // 名字是模型起的，宽度当对抗输入处理：`session::NAME_MAX_CHARS`
                // 给的是 24 个字符的余量，不是「不超过 12 个汉字」那句提示的
                // 保证——真给满 24 个汉字就是 48 列。这句标题的尾巴「—— F2
                // 返回看板」/「—— F2 goes back」是屏幕上唯一说得出怎么退出
                // 这个会话的地方，名字不裁的话会把它顶出边框，用户连「有这个
                // 键」这件事都看不见（这个项目已经出过一次这个形状的 bug：
                // 键存在，但屏幕上哪儿都没写）。
                //
                // 18 列是量出来的：60 列（本仓库测的最窄宽度）——会话内容区
                // 左右不再画边框（复制文字不该带上边框字符），这笔账不用再
                // 减那 2 列——减前缀「Session 1 · 」（英文最长档，12 列）、
                // 减分隔符「 · 」（3 列）、减尾巴「 —— F2 goes back」（英文
                // 最长档，16 列），剩下给 `project` 和名字总共 29 列；
                // `truncate` 真裁了会多出一列，所以传 17 留 1 列余量——
                // `project` 在这个视图里通常只是最后一段目录名，不会把这份
                // 预算吃光。
                format!("{project} · {}", truncate(&s.tag, 17))
            }
        })
        .unwrap_or_default();
    let title = match (app.connected, app.attach_only.is_some()) {
        (true, false) => crate::i18n::msg::session_title(app.lang, id, &here),
        (false, false) => crate::i18n::msg::session_title_disconnected(app.lang, id, &here),
        // `dct attach`：F2 关掉这个标签，不是回看板。
        (true, true) => crate::i18n::msg::session_title_attached(app.lang, id, &here),
        (false, true) => crate::i18n::msg::session_title_attached_disconnected(app.lang, id, &here),
    };
    // 实色档：标题条占一行、自己铺底色，会话内容区不再画任何边框。
    // 断连时整条标题换成红底黑字——原来那条红色边框只有一像素宽的观感，
    // 而这一屏最要紧的一句话恰恰是「你看到的画面可能是过期的」。
    if let Some(bar) = super::bar_style(app.bar) {
        let bar = if app.connected {
            bar
        } else {
            Style::default().bg(Color::Red).fg(Color::Black)
        };
        let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(area);
        f.render_widget(Paragraph::new(title).style(bar), rows[0]);
        f.render_widget(Paragraph::new(screen_to_lines(&app.screen)), rows[1]);
        let inner = rows[1];
        app.screen_origin = Some((inner.x, inner.y));
        app.screen_area = Some((inner.width, inner.height));
        if let Some(pos) = cursor_at(app, inner) {
            f.set_cursor_position(pos);
        }
        if let Some(pick) = &app.theme_pick {
            draw_theme_pick(f, inner, app, pick);
        }
        draw_stale_note(f, rows[0], app, id);
        return;
    }
    // 内容区左上角/宽高**从 `header()` 的返回值拿**，不手算表头高度——这正是
    // `App::screen_origin` 的文档警告的那类 bug：布局一改，手算的数就悄悄
    // 错了，而且错得很安静（鼠标点在哪、光标画在哪全靠它）。
    //
    // 换成表头之后底下那条横线没了，**agent 的屏幕反而多出一行**：原来
    // 上下各一条边框吃掉两行，现在标题一行 + 细线一行也是两行，但那两行
    // 全在上面，下面整块都是内容。
    let inner = super::widgets::header(f, area, &title, border_style);
    f.render_widget(Paragraph::new(screen_to_lines(&app.screen)), inner);
    // 会话内容区左上角在真实终端上的坐标，鼠标事件换算列/行要用它。
    // 必须在这里记，不能让 `handle_mouse` 自己硬算边框宽度——布局改了
    // 硬算的数就错了，而且错得很安静（见 `App::screen_origin` 的文档）。
    app.screen_origin = Some((inner.x, inner.y));
    app.screen_area = Some((inner.width, inner.height));
    // 把 agent 屏幕里的光标位置映射到真实终端上。没有这一步用户
    // 看到的只是一张死截图，不知道自己打的字会落在哪。**什么时候不该画**
    // 全在 `cursor_at` 里，两个画法分支共用那一份。
    if let Some(pos) = cursor_at(app, inner) {
        f.set_cursor_position(pos);
    }
    if let Some(pick) = &app.theme_pick {
        draw_theme_pick(f, inner, app, pick);
    }
    draw_stale_note(
        f,
        Rect {
            height: 1,
            ..area
        },
        app,
        id,
    );
}

/// 远程画面旧过 2 秒：标题那一行的右角写「n 秒前」。画在标题行上而不是
/// 画面里——画面是 agent 的，盖住它一格就是盖住它一个字。
fn draw_stale_note(f: &mut Frame, title_row: Rect, app: &App, id: u32) {
    let Some(note) = super::grid::stale_note(app.remote.ages.get(&id).copied(), app.lang) else {
        return;
    };
    let note = format!(" {note} ");
    let w = (display_width(&note) as u16).min(title_row.width);
    let at = Rect {
        x: title_row.x + title_row.width - w,
        width: w,
        ..title_row
    };
    f.render_widget(
        Paragraph::new(note).style(Style::default().add_modifier(Modifier::REVERSED)),
        at,
    );
}

/// **这个函数里不许改 `app.message`。** 主循环在调用它之后可能直接
/// `continue` 回循环顶部，跳过了循环末尾清理陈旧消息的那一段——在这里
/// 设一条消息，它会一直挂在屏幕上直到下一次按键。同理也不用 `?` 把
/// `app.client()` 的错误往上抛：鼠标事件一秒钟能来几十个，某一次因为
/// 断线送失败不该让整个界面跟着退出——下一帧的 `Screen` 探测自然会把
/// `connected` 标成假，断连提示走那条既有的路。
///
/// 返回这次事件有没有真的送出一次请求（滚动，或者转发点击/松开）。调用方
/// （`run()`）靠这个判断值不值得为它触发一次完整的「取 Screen、重绘」——
/// 纯移动这类被就地丢弃的事件占了鼠标事件的大多数，不该背上这个代价
/// （见 `run()` 里排空鼠标事件那段的注释）。没有任何一条路径会失败到需要
/// 报错的地步，所以是 `bool` 不是 `Result<()>`——把「这里不会出错」这件事
/// 写进类型里，比只写在注释里更可信，调用点也就不再需要一个不会触发的 `?`。
pub(crate) fn handle_mouse(app: &mut App, m: MouseEvent) -> bool {
    let View::Attached(id) = app.view else {
        return false;
    };
    // 浮层开着时鼠标不穿过去：浮层盖住的那块地方，点下去会落在 agent
    // 画面上它**看不见**的位置上。键盘归浮层，鼠标也一样。
    if app.theme_pick.is_some() {
        return false;
    }
    let (up, forwardable) = match m.kind {
        MouseEventKind::ScrollUp => (true, Some(MouseForwardKind::WheelUp)),
        MouseEventKind::ScrollDown => (false, Some(MouseForwardKind::WheelDown)),
        MouseEventKind::Down(b) => (false, Some(MouseForwardKind::Press(button_code(b)))),
        MouseEventKind::Up(b) => (false, Some(MouseForwardKind::Release(button_code(b)))),
        // 纯移动（以及拖拽）不转发：Claude Code 开了 ?1003h，每动一下就是
        // 一个事件，全部经 socket 转发过去量很大，换来的只是悬停高亮。
        // 这是有意的部分实现，不是遗漏。
        _ => (false, None),
    };
    let Some(kind) = forwardable else {
        return false;
    };

    let is_wheel = matches!(
        kind,
        MouseForwardKind::WheelUp | MouseForwardKind::WheelDown
    );
    if is_wheel {
        match wheel_action(&app.scroll, up) {
            ScrollAction::Ignore => return false,
            ScrollAction::Scroll(n) => {
                let _ = app.client().and_then(|c| {
                    c.call(Request::Scroll {
                        id,
                        by: ScrollBy::Rows(n),
                    })
                });
                return true;
            }
            ScrollAction::Forward => {}
        }
    } else if !app.scroll.agent_owns {
        // 不收鼠标的 agent 收到点击/松开事件只会看到一串乱码。
        return false;
    }

    // 终端坐标减掉内容区左上角，换算成 agent 画面里的坐标。`checked_sub`
    // 只挡得住点在上边框上方（结果会是负数）的那一半越界——左右不再画
    // 边框，没有「点在边框上」这回事了；点在内容区右边或下边（底栏）的
    // 点击减完还是个合法的非负数，照样会被转发过去，只是行/列比 agent
    // 实际画面多出那么一两个。真实 agent 收到一个越界的行列会直接忽略，
    // 不是活的 bug；真要在这里也挡住，需要的是内容区的宽高（一个 Rect），
    // 而不是只有左上角这一个点——`screen_origin` 目前只存了原点，补一个
    // 矩形是下一次改这块的事，这次不做。
    let Some((col, row)) = app
        .screen_origin
        .and_then(|(c0, r0)| Some((m.column.checked_sub(c0)?, m.row.checked_sub(r0)?)))
    else {
        return false;
    };

    let _ = app.client().and_then(|c| {
        c.call(Request::Mouse {
            id,
            event: MouseForward {
                col,
                row,
                kind,
                shift: m.modifiers.contains(KeyModifiers::SHIFT),
                alt: m.modifiers.contains(KeyModifiers::ALT),
                ctrl: m.modifiers.contains(KeyModifiers::CONTROL),
            },
        })
    });
    true
}

fn button_code(b: MouseButton) -> u8 {
    match b {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{SessionInfo, SessionState};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn session(id: u32, state: SessionState) -> SessionInfo {
        SessionInfo {
            id,
            profile: "claude".into(),
            dir: "/tmp/a".into(),
            state,
            activity: String::new(),
            is_agent: true,
            tag: String::new(),
            last_active_ms: 0,
            machine: None,
        }
    }

    /// 临时目录里的路径不带空格，这是常态。
    #[test]
    fn a_plain_path_goes_in_bare_with_one_trailing_space() {
        assert_eq!(
            path_as_input(Path::new("/tmp/dct-pastes/paste-1-0.png")),
            "/tmp/dct-pastes/paste-1-0.png "
        );
    }

    /// 用户名里有空格的 Windows 机器上，临时目录就是这个样子。不加引号的话
    /// agent 只会看到 `C:\Users\Li` ——一条看着还挺像样的假路径。
    #[test]
    fn a_path_with_a_space_is_quoted() {
        assert_eq!(
            path_as_input(Path::new(r"C:\Users\Li Ming\Temp\paste-1-0.png")),
            r#""C:\Users\Li Ming\Temp\paste-1-0.png" "#
        );
    }

    fn attached_app() -> (App, tempfile::TempDir) {
        let (mut app, d) = App::test_app();
        app.view = View::Attached(1);
        (app, d)
    }

    fn screen_text(term: &ratatui::Terminal<ratatui::backend::TestBackend>) -> String {
        let buf = term.backend().buffer();
        let a = buf.area;
        (0..a.height)
            .flat_map(|y| (0..a.width).map(move |x| (x, y)))
            .filter_map(|(x, y)| buf.cell((x, y)).map(|c| c.symbol().to_string()))
            .collect::<String>()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect()
    }

    /// 断连时这一行的预算全部让给警告和退路，名字整个不画——不是裁短。
    ///
    /// **只测中文（`Lang::Zh`）。** 断连标题本来就比连上时多出一整句「连接
    /// 已断开，画面可能过期」，这笔账在这次改动之前就已经存在：哪怕名字
    /// 是空字符串，英文版在 60 列上尾巴的「goes back」也已经被裁没了（探针
    /// 量过：`"(disconnected, may be out of date) —— F2"`，`goes back`
    /// 四个字整个不见）。那是另一件事，有自己的宽度测试要补，不该在这条
    /// 测试里一起断言——这条测试要钉住的是**这个功能没有让它更糟**，而不是
    /// 顺手把预先就存在的窟窿也堵上。中文版在两个宽度下都放得下尾巴（同样
    /// 探针量过），所以能干净地证明「名字不裁、直接不画」这个决定本身是够的。
    #[test]
    fn a_disconnected_title_drops_the_name_to_save_room_for_the_way_out() {
        use ratatui::backend::TestBackend;

        for width in [80u16, 60] {
            let (mut app, _dir) = App::test_app();
            app.connected = false;
            let mut s = session(1, SessionState::Idle);
            s.dir = "/w/a".into();
            s.tag = "修".repeat(24);
            app.set_sessions(vec![s]);
            app.view = View::Attached(1);

            let mut term = Terminal::new(TestBackend::new(width, 24)).unwrap();
            term.draw(|f| draw(f, f.area(), &mut app)).unwrap();

            let c = screen_text(&term);
            assert!(
                c.contains("F2返回看板"),
                "{width} 列下断连标题丢了退出提示：{c}"
            );
            assert!(
                !c.contains('修'),
                "{width} 列下断连标题不该再画名字，它把预算让给了警告和退路：{c}"
            );
        }
    }

    /// 名字是模型起的，宽度当对抗输入处理：`session::NAME_MAX_CHARS` 给的是
    /// 24 个字符的余量，不是「不超过 12 个汉字」那句提示的承诺——真给满
    /// 24 个汉字就是 48 列。标题尾巴「F2 返回看板」是屏幕上唯一说得出怎么
    /// 退出这个会话的地方，名字不裁的话会把它顶出边框：这个项目已经出过
    /// 一次同样形状的 bug（键存在，但屏幕上哪儿都没写），不是假设的风险。
    ///
    /// 两个宽度都测：60 列是仓库里既有宽度测试用的最窄档，80 列是最常见
    /// 的终端下限。
    #[test]
    fn a_long_name_never_pushes_the_way_back_off_the_title() {
        use ratatui::backend::TestBackend;

        for width in [80u16, 60] {
            let (mut app, _dir) = App::test_app();
            let mut s = session(1, SessionState::Idle);
            s.dir = "/w/a".into();
            s.tag = "修".repeat(24);
            app.set_sessions(vec![s]);
            app.view = View::Attached(1);

            let mut term = Terminal::new(TestBackend::new(width, 24)).unwrap();
            term.draw(|f| draw(f, f.area(), &mut app)).unwrap();

            let c = screen_text(&term);
            assert!(
                c.contains("F2返回看板"),
                "{width} 列下一个 48 列宽的名字把退出提示顶出了标题：{c}"
            );
        }
    }

    /// F6 打开配色浮层，光标落在**当前那一档**上——不是列表第一项。
    /// 落在第一项的话，用户按一下方向键就已经把自己现在用的这一档丢了，
    /// 而他还没看清列表里有什么。
    #[test]
    fn f6_opens_the_color_picker_on_the_current_theme() {
        let (mut app, _d) = attached_app();
        app.bar = BarTheme::Green;

        handle_key(&mut app, key(KeyCode::F(6))).unwrap();

        let pick = app.theme_pick.as_ref().expect("该开了浮层");
        assert_eq!(
            pick.state
                .selected()
                .and_then(|i| BarTheme::all().get(i))
                .copied(),
            Some(BarTheme::Green),
        );
        assert_eq!(app.bar, BarTheme::Green, "只是开窗，还没改任何东西");
        assert!(matches!(app.view, View::Attached(1)), "底下那一屏没变");
    }

    /// 方向键**当场换配色**：这一层的全部意义就是「在真实画面上看它什么样」，
    /// 要按 Enter 才看得见的话，这个浮层跟设置页那张列表没有区别。
    ///
    /// 当场换但**不落盘**：试穿不是买。落盘的话，试到一半按 Esc 走人，
    /// 下次开 dct 冒出来的是他试过、没要的那一档。
    #[test]
    fn arrowing_in_the_picker_recolors_right_away_but_writes_nothing() {
        let (mut app, _d) = attached_app();
        app.bar = BarTheme::Gray;
        handle_key(&mut app, key(KeyCode::F(6))).unwrap();

        handle_key(&mut app, key(KeyCode::Down)).unwrap();

        assert_eq!(app.bar, BarTheme::all()[1], "下一档要当场生效");
        assert_eq!(
            crate::settings::load_bar_theme(&settings_path_for_socket(&app.socket)),
            None,
            "试穿不落盘",
        );
        assert!(app.theme_pick.is_some(), "浮层还开着");
    }

    /// Enter = 买下来：关窗、留住这一档，而且落盘——不落盘的话下次开 dct
    /// 又变回去，跟设置页那条路一个道理。
    #[test]
    fn enter_keeps_the_color_and_writes_it_to_disk() {
        let (mut app, _d) = attached_app();
        app.bar = BarTheme::Gray;
        handle_key(&mut app, key(KeyCode::F(6))).unwrap();
        handle_key(&mut app, key(KeyCode::Down)).unwrap();
        let chosen = app.bar;

        handle_key(&mut app, key(KeyCode::Enter)).unwrap();

        assert!(app.theme_pick.is_none(), "该关窗了");
        assert_eq!(app.bar, chosen);
        assert_eq!(
            crate::settings::load_bar_theme(&settings_path_for_socket(&app.socket)),
            Some(chosen),
            "必须落盘，否则下次开又变回去",
        );
        assert!(
            matches!(app.view, View::Attached(1)),
            "关窗回到会话，不是看板"
        );
    }

    /// Esc = 不买：**配色要还原**。方向键是当场生效的，不还原的话「取消」
    /// 和「确定」在屏幕上一模一样，区别要等下次开 dct 才看得出来。
    ///
    /// 还原成**开窗那一刻**那一档，不是上一次按键之前那一档——连按三下
    /// 方向键之后按 Esc，回去的是最初那件。
    #[test]
    fn esc_puts_the_color_back_the_way_it_was() {
        let (mut app, _d) = attached_app();
        app.bar = BarTheme::Purple;
        handle_key(&mut app, key(KeyCode::F(6))).unwrap();
        for _ in 0..3 {
            handle_key(&mut app, key(KeyCode::Down)).unwrap();
        }
        assert_ne!(app.bar, BarTheme::Purple, "前提：试穿真的换了颜色");

        handle_key(&mut app, key(KeyCode::Esc)).unwrap();

        assert!(app.theme_pick.is_none(), "该关窗了");
        assert_eq!(app.bar, BarTheme::Purple, "试过没要，得穿回原来那件");
        assert_eq!(
            crate::settings::load_bar_theme(&settings_path_for_socket(&app.socket)),
            None,
            "取消当然不落盘",
        );
    }

    /// 浮层是**模态**的：开着的时候一个键都不落到下面那一层，也不转发给
    /// agent。拿 F2 当探针——它是这一屏最有力的一个键（回看板），它都被吃掉了，
    /// 普通字符更不会漏过去。
    ///
    /// 不拦的话，方向键会照常送进 agent：试一次配色，Claude Code 的历史
    /// 记录跟着上下翻了一遍。
    #[test]
    fn the_picker_is_modal_and_swallows_everything_else() {
        let (mut app, _d) = attached_app();
        app.bar = BarTheme::Gray;
        handle_key(&mut app, key(KeyCode::F(6))).unwrap();

        handle_key(&mut app, key(KeyCode::F(2))).unwrap();
        handle_key(&mut app, key(KeyCode::Char('a'))).unwrap();

        assert!(matches!(app.view, View::Attached(1)), "F2 不该穿过浮层");
        assert!(app.theme_pick.is_some(), "浮层还开着");
        assert_eq!(app.bar, BarTheme::Gray, "普通键不该改配色");
    }

    /// **agent 关了光标，dct 就不许画。** 干活中的 agent 差不多都关着它，
    /// 而 `screen_cursor` 那个坐标仍然跟着每一次重绘满屏乱跑——照着画就是
    /// 一个在屏幕上到处蹦的方块，而且那个方块不是 agent 画的，是 dct 按上去的。
    #[test]
    fn a_hidden_cursor_is_not_drawn() {
        let (mut app, _d) = attached_app();
        let inner = Rect::new(0, 1, 80, 20);
        app.screen_cursor = (5, 9);

        assert_eq!(cursor_at(&app, inner), Some((9, 6)), "前提：平时是画的");

        app.screen_cursor_hidden = true;
        assert_eq!(cursor_at(&app, inner), None, "agent 藏了光标就别画");
    }

    /// 浮层开着时也不画：光标存在的全部理由是「我打的字会落在哪」，而这时候
    /// 键盘归浮层，那个坐标已经不回答这个问题了。
    #[test]
    fn the_cursor_steps_aside_while_the_picker_is_open() {
        let (mut app, _d) = attached_app();
        let inner = Rect::new(0, 1, 80, 20);
        app.screen_cursor = (5, 9);
        handle_key(&mut app, key(KeyCode::F(6))).unwrap();

        assert_eq!(cursor_at(&app, inner), None);
    }

    /// 越出内容区的坐标一直是不画的，这条老行为不能被上面两条顺手改掉。
    #[test]
    fn a_cursor_past_the_edge_is_still_not_drawn() {
        let (mut app, _d) = attached_app();
        let inner = Rect::new(0, 1, 80, 20);

        app.screen_cursor = (20, 0);
        assert_eq!(cursor_at(&app, inner), None, "行越界");
        app.screen_cursor = (0, 80);
        assert_eq!(cursor_at(&app, inner), None, "列越界");
    }

    /// 浮层真的画在屏幕上，而且**画在会话画面里**——它是个能看见的东西，
    /// 不是一个只存在于 `App` 里的模式。
    ///
    /// 顺带把光标那条也压在真实的一帧上：`cursor_at` 的单测只钉了那个函数
    /// 自己的判断，**它有没有被 `draw` 用上**是另一回事——两个画法分支各有
    /// 一处调用点，漏掉一处的症状正是这次要修的那个到处蹦的方块。
    #[test]
    fn the_open_picker_is_actually_on_screen_and_takes_the_cursor_off() {
        use ratatui::backend::TestBackend;
        let (mut app, _dir) = App::test_app();
        app.set_sessions(vec![session(1, SessionState::Idle)]);
        app.view = View::Attached(1);
        app.screen_cursor = (5, 9);

        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| draw(f, f.area(), &mut app)).unwrap();
        let with_cursor = term.get_cursor_position().unwrap();
        assert_ne!(
            (with_cursor.x, with_cursor.y),
            (0, 0),
            "前提：平时这一帧真的把终端光标按进了画面里"
        );

        handle_key(&mut app, key(KeyCode::F(6))).unwrap();
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| draw(f, f.area(), &mut app)).unwrap();

        let c = screen_text(&term);
        for t in BarTheme::all() {
            assert!(
                c.contains(t.label(app.lang)),
                "浮层里少了「{}」这一档：{c}",
                t.label(app.lang)
            );
        }
        let p = term.get_cursor_position().unwrap();
        assert_eq!(
            (p.x, p.y),
            (0, 0),
            "浮层开着这一帧不该再按光标——它还停在终端的初始位置上"
        );
    }

    /// 同上，换 agent 自己关光标那条：**画的时候真的问了这件事**。
    #[test]
    fn a_hidden_cursor_never_reaches_the_terminal() {
        use ratatui::backend::TestBackend;
        let (mut app, _dir) = App::test_app();
        app.set_sessions(vec![session(1, SessionState::Idle)]);
        app.view = View::Attached(1);
        app.screen_cursor = (5, 9);
        app.screen_cursor_hidden = true;

        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| draw(f, f.area(), &mut app)).unwrap();

        let p = term.get_cursor_position().unwrap();
        assert_eq!(
            (p.x, p.y),
            (0, 0),
            "agent 关了光标，这一帧就不该把终端光标按到画面里"
        );
    }

    /// 窄窗口上也得画出来。放不下就整个不画的话，按 F6 会变成「键盘没反应、
    /// 屏幕上什么都没有」——一个看不见也不知道怎么出去的模式。
    #[test]
    fn even_a_cramped_window_still_shows_the_picker() {
        use ratatui::backend::TestBackend;
        let (mut app, _dir) = App::test_app();
        app.set_sessions(vec![session(1, SessionState::Idle)]);
        app.view = View::Attached(1);
        handle_key(&mut app, key(KeyCode::F(6))).unwrap();

        let mut term = Terminal::new(TestBackend::new(24, 10)).unwrap();
        term.draw(|f| draw(f, f.area(), &mut app)).unwrap();

        let c = screen_text(&term);
        assert!(
            c.contains(BarTheme::all()[0].label(app.lang)),
            "窄窗口上浮层整个没了：{c}"
        );
    }

    #[test]
    fn f4_toggles_copy_mode_and_is_never_forwarded_to_the_agent() {
        let (mut app, _d) = attached_app();
        assert!(!app.copy_mode);

        handle_key(&mut app, key(KeyCode::F(4))).unwrap();
        assert!(app.copy_mode, "第一下打开");

        handle_key(&mut app, key(KeyCode::F(4))).unwrap();
        assert!(!app.copy_mode, "第二下关掉");

        // F4 是 dct 自己吃掉的键，一个字节都不能落进 agent 的输入
        assert_eq!(crate::ui::key_to_input(&key(KeyCode::F(4))), None);
    }

    /// 复制模式是「此刻正在复制」的临时状态，不是配置。**进会话时复位**——
    /// 不管上一个会话是怎么离开的（F2、agent 自己退出），下一个会话
    /// 一定从「鼠标归 agent」开始。
    ///
    /// 在**进入**这一侧复位，而不是在三条离开的路上各写一次：`enter_session`
    /// 只是「进」这一侧两个构造器之一（另一个是 `create_session`，见
    /// `create_session_resets_copy_mode_for_a_freshly_created_session`），
    /// 两处合起来才盖住所有会落到 `View::Attached` 的路径。而离开有好几条
    /// 路（F2、agent 自己退出、守护进程报会话没了），散在不同模块里，为这
    /// 一个字段在每条路上各写一次复位，漏一条就是一个不会报错的洞。
    #[test]
    fn entering_a_session_always_starts_outside_copy_mode() {
        let (mut app, _d) = App::test_app();
        app.copy_mode = true;

        crate::ui::enter_session(&mut app, 1);

        assert!(!app.copy_mode, "上一个会话的复制模式不能粘到下一个会话");
    }

    #[test]
    fn f3_jumps_straight_to_the_next_running_session() {
        // 不用先退回看板：从会话 1 按 F3 直接落在下一个在跑的会话上。
        let (mut app, _dir) = App::test_app();
        app.set_sessions(vec![
            session(1, SessionState::Working),
            session(2, SessionState::Stopped),
            session(3, SessionState::Idle),
        ]);
        app.view = View::Attached(1);
        handle_key(&mut app, key(KeyCode::F(3))).unwrap();
        assert!(
            matches!(app.view, View::Attached(3)),
            "跳过停掉的 2，落在 3 上"
        );
        assert!(app.need_sessions, "会话标题要显示新会话的项目名");
    }

    /// F3 会跨过项目边界，而**光标是「当前项目」唯一的答案处**——它必须
    /// 跟着人走。不挪的话，用户从 a 的会话 F3 到 b 的会话、再按 F2 回看板，
    /// 底栏还写着 a、`n` 也会开在 a，而他刚从 b 里出来。
    ///
    /// 断言落在光标所在的**项目**上，不是「视图变成了 Attached」——
    /// 后者对着没修的代码照样通过。
    #[test]
    fn f3_into_another_project_takes_the_cursor_with_it() {
        let (mut app, _dir) = App::test_app();
        let in_dir = |id: u32, dir: &str| SessionInfo {
            id,
            profile: "claude".into(),
            dir: dir.into(),
            state: SessionState::Working,
            activity: String::new(),
            is_agent: true,
            tag: String::new(),
            last_active_ms: 0,
            machine: None,
        };
        app.set_sessions(vec![in_dir(1, "/w/a"), in_dir(2, "/w/b")]);
        // 行：[a 合成一行（会话 1）, b 合成一行（会话 2）]——先站在 a 的会话上
        app.list_state.select(Some(0));
        assert_eq!(
            app.current_group().map(|g| g.name.clone()),
            Some("a".to_string()),
            "前提：当前项目是 a"
        );
        app.view = View::Attached(1);

        handle_key(&mut app, key(KeyCode::F(3))).unwrap();

        assert!(matches!(app.view, View::Attached(2)), "跳到了 b 的会话");
        assert_eq!(
            app.current_group().map(|g| g.name.clone()),
            Some("b".to_string()),
            "当前项目必须跟着人走到 b——否则 F2 回看板时屏幕和状态各说各话"
        );
        assert_eq!(app.selected_session().map(|s| s.id), Some(2));
    }

    /// 同一个会话开在两处：另一边把尺寸改了（快照行数跟我们报的不一样），这边一打字
    /// 就把 `sent_size` 清掉，下一帧重新报——谁在打字按谁的尺寸。行数对得上就不动，
    /// 免得每个键都发一次 `Resize`（那会让 agent 每个键重排一次）。
    #[test]
    fn typing_reclaims_the_size_only_when_someone_else_changed_it() {
        let (mut app, _dir) = App::test_app();
        app.view = View::Attached(1);
        app.sent_size = Some((1, 3, 80));
        app.screen = vec![Vec::new(); 3];
        handle_key(&mut app, key(KeyCode::Char('a'))).unwrap();
        assert_eq!(app.sent_size, Some((1, 3, 80)), "行数对得上：不重报");

        app.screen = vec![Vec::new(); 2];
        handle_key(&mut app, key(KeyCode::Char('b'))).unwrap();
        assert_eq!(app.sent_size, None, "别人改小了：下一帧重报");
    }

    /// 还没拿到过一帧（`screen` 空）或 `sent_size` 记的是别的会话：不动。
    #[test]
    fn reclaim_ignores_an_empty_screen_and_other_sessions() {
        let (mut app, _dir) = App::test_app();
        app.sent_size = Some((1, 3, 80));
        app.screen = Vec::new();
        super::super::reclaim_size_on_input(&mut app, 1);
        assert_eq!(app.sent_size, Some((1, 3, 80)));
        app.screen = vec![Vec::new(); 2];
        super::super::reclaim_size_on_input(&mut app, 2);
        assert_eq!(app.sent_size, Some((1, 3, 80)));
    }

    /// `dct attach`：一个终端标签一个会话。F3 不跳（标签和会话会对不上），给一句话；
    /// F2 离开会话，主循环看见 `attach_only_left` 就退出，不回看板。
    #[test]
    fn attach_only_f3_stays_and_f2_leaves() {
        let (mut app, _dir) = App::test_app();
        let in_dir = |id: u32, dir: &str| SessionInfo {
            id,
            profile: "claude".into(),
            dir: dir.into(),
            state: SessionState::Working,
            activity: String::new(),
            is_agent: true,
            tag: String::new(),
            last_active_ms: 0,
            machine: None,
        };
        app.set_sessions(vec![in_dir(1, "/w/a"), in_dir(2, "/w/b")]);
        app.attach_only = Some(1);
        app.view = View::Attached(1);
        assert!(!super::super::attach_only_left(&app));

        handle_key(&mut app, key(KeyCode::F(3))).unwrap();
        assert!(matches!(app.view, View::Attached(1)), "F3 不换会话");
        assert_eq!(
            app.message.text,
            crate::i18n::msg::switch_sessions_elsewhere(app.lang),
            "不能是个没反应的死键"
        );

        handle_key(&mut app, key(KeyCode::F(2))).unwrap();
        assert!(super::super::attach_only_left(&app), "F2 之后主循环该退出");
    }

    /// 平常的 dct 永远不因为离开会话而退出；`dct attach` 落到别的会话上也算离开。
    #[test]
    fn attach_only_left_only_in_attach_mode() {
        let (mut app, _dir) = App::test_app();
        app.view = View::Board;
        assert!(!super::super::attach_only_left(&app));
        app.attach_only = Some(1);
        app.view = View::Attached(2);
        assert!(super::super::attach_only_left(&app));
    }

    /// 同上，但目标会话所在的组正**折叠**着。折叠的组在 `rows` 里一行会话都
    /// 没有，只在行里搜的实现会一无所获、光标一动不动——人已经在 b 的会话里，
    /// 按 F2 回看板时底栏还写着 a，`n` 也开在 a。折叠是列表的显示偏好，
    /// 不该让 F3 变成半个动作。
    #[test]
    fn f3_into_a_collapsed_project_takes_the_cursor_with_it() {
        let (mut app, _dir) = App::test_app();
        let in_dir = |id: u32, dir: &str| SessionInfo {
            id,
            profile: "claude".into(),
            dir: dir.into(),
            state: SessionState::Working,
            activity: String::new(),
            is_agent: true,
            tag: String::new(),
            last_active_ms: 0,
            machine: None,
        };
        app.set_sessions(vec![in_dir(1, "/w/a"), in_dir(2, "/w/b")]);
        // 把 b 折起来（合成行折成一行 `▸` 组头），再回到 a 的会话上
        app.list_state.select(Some(1));
        super::super::toggle_collapse(&mut app);
        assert!(app.groups[1].collapsed, "前提：b 是折叠的");
        app.list_state.select(Some(0));
        app.view = View::Attached(1);

        handle_key(&mut app, key(KeyCode::F(3))).unwrap();

        assert!(matches!(app.view, View::Attached(2)), "跳到了 b 的会话");
        assert_eq!(
            app.current_group().map(|g| g.name.clone()),
            Some("b".to_string()),
            "折叠不该把当前项目冻在 a 上"
        );
        assert_eq!(app.selected_session().map(|s| s.id), Some(2));
    }

    fn mod_key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    /// 每个「上一个」键都走同一条路：往回跳、跳过已停止的、到头回绕。
    #[test]
    fn previous_keys_jump_back_skipping_stopped_and_wrapping() {
        let prev_keys = [
            mod_key(KeyCode::F(3), KeyModifiers::CONTROL),
            mod_key(KeyCode::F(3), KeyModifiers::SHIFT),
            key(KeyCode::F(8)),
        ];
        for k in prev_keys {
            let (mut app, _dir) = App::test_app();
            app.set_sessions(vec![
                session(1, SessionState::Working),
                session(2, SessionState::Stopped),
                session(3, SessionState::Idle),
            ]);
            app.view = View::Attached(3);
            handle_key(&mut app, k).unwrap();
            assert!(matches!(app.view, View::Attached(1)), "{k:?}：跳过停掉的 2");
            handle_key(&mut app, k).unwrap();
            assert!(matches!(app.view, View::Attached(3)), "{k:?}：到头回绕");
            assert!(app.need_sessions);
        }
    }

    #[test]
    fn plain_and_alt_f3_still_mean_next() {
        for k in [
            key(KeyCode::F(3)),
            mod_key(KeyCode::F(3), KeyModifiers::ALT),
        ] {
            let (mut app, _dir) = App::test_app();
            app.set_sessions(vec![
                session(1, SessionState::Working),
                session(2, SessionState::Idle),
                session(3, SessionState::Idle),
            ]);
            app.view = View::Attached(1);
            handle_key(&mut app, k).unwrap();
            assert!(matches!(app.view, View::Attached(2)), "{k:?}");
        }
    }

    #[test]
    fn previous_key_into_another_project_takes_the_cursor_with_it() {
        let (mut app, _dir) = App::test_app();
        let in_dir = |id: u32, dir: &str| SessionInfo {
            dir: dir.into(),
            ..session(id, SessionState::Working)
        };
        app.set_sessions(vec![in_dir(1, "/w/a"), in_dir(2, "/w/b")]);
        app.list_state.select(Some(1)); // [a（1）, b（2）] 各合成一行
        app.view = View::Attached(2);

        handle_key(&mut app, mod_key(KeyCode::F(3), KeyModifiers::SHIFT)).unwrap();

        assert!(matches!(app.view, View::Attached(1)));
        assert_eq!(
            app.current_group().map(|g| g.name.clone()),
            Some("a".to_string()),
            "光标跟着人走回 a"
        );
        assert_eq!(app.selected_session().map(|s| s.id), Some(1));
    }

    #[test]
    fn previous_keys_say_so_when_this_is_the_only_running_session() {
        for k in [
            mod_key(KeyCode::F(3), KeyModifiers::CONTROL),
            mod_key(KeyCode::F(3), KeyModifiers::SHIFT),
            key(KeyCode::F(8)),
        ] {
            let (mut app, _dir) = App::test_app();
            app.set_sessions(vec![
                session(1, SessionState::Working),
                session(2, SessionState::Stopped),
            ]);
            app.view = View::Attached(1);
            handle_key(&mut app, k).unwrap();
            assert!(matches!(app.view, View::Attached(1)), "{k:?} 不能跳回自己");
            assert_eq!(
                app.message.text,
                crate::i18n::text(crate::i18n::Key::NoOtherRunningSession, app.lang),
                "{k:?}"
            );
        }
    }

    #[test]
    fn f3_says_so_when_this_is_the_only_running_session() {
        // 唯一在跑的会话按 F3：不能跳回自己，也不能悄无声息什么都不做。
        let (mut app, _dir) = App::test_app();
        app.set_sessions(vec![session(1, SessionState::Working)]);
        app.view = View::Attached(1);
        handle_key(&mut app, key(KeyCode::F(3))).unwrap();
        assert!(matches!(app.view, View::Attached(1)), "不能跳回自己");
        assert!(!app.message.text.is_empty(), "得说一句，不能默不作声");
    }

    /// `handle_mouse` 靠 `screen_origin` 把终端坐标换算成 agent 画面里的
    /// 坐标，自己绝不硬算边框宽度——这条测试钉住 `draw` 真的记对了那个
    /// 坐标。少了它，`draw` 里 `app.screen_origin = Some((area.x, area.y))`
    /// （漏掉上边框的 `+1` 偏移）这种改动全量测试照样全绿，因为没有
    /// 别的测试断言过这个字段的值——鼠标点哪儿都会偏一格，而且偏得悄无
    /// 声息，正是 `screen_origin` 这个字段本来要防的那类 bug。
    ///
    /// 会话内容区左右不再画边框（复制文字不该带上边框字符），上下还各有
    /// 一行——`x` 因此该等于 `area.x` 本身，`y` 还是 `area.y + 1`。
    #[test]
    fn draw_records_the_bordered_content_corner_as_the_screen_origin() {
        use ratatui::backend::TestBackend;

        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let (mut app, _dir) = App::test_app();
        app.sessions = vec![session(1, SessionState::Working)];
        app.view = View::Attached(1);
        // 不用整块屏幕：故意给一个不是 (0, 0) 的偏移，这样如果 `draw` 悄悄
        // 写成了直接抄一个写死的常数，这条测试都能抓出来，而不是恰好在
        // (0, 0) 时侥幸对上。
        let area = Rect {
            x: 3,
            y: 2,
            width: 40,
            height: 12,
        };

        term.draw(|f| draw(f, area, &mut app)).unwrap();

        assert_eq!(
            app.screen_origin,
            Some((area.x, area.y + 1)),
            "内容区左上角左右不再有边框，上边框还要算 +1"
        );
    }

    fn own(agent_owns: bool, max: usize, offset: usize, new_lines: usize) -> ScrollState {
        ScrollState {
            agent_owns,
            alt_screen: false,
            max,
            offset,
            new_lines,
        }
    }

    #[test]
    fn an_agent_that_wants_the_mouse_gets_the_wheel() {
        assert!(matches!(
            wheel_action(&own(true, 0, 0, 0), true),
            ScrollAction::Forward
        ));
    }

    #[test]
    fn otherwise_dct_scrolls_three_rows_per_notch() {
        assert!(matches!(
            wheel_action(&own(false, 500, 0, 0), true),
            ScrollAction::Scroll(3)
        ));
        assert!(matches!(
            wheel_action(&own(false, 500, 10, 0), false),
            ScrollAction::Scroll(-3)
        ));
    }

    #[test]
    fn there_is_nothing_to_scroll_when_there_is_no_history() {
        assert!(matches!(
            wheel_action(&own(false, 0, 0, 0), true),
            ScrollAction::Ignore
        ));
    }

    #[test]
    fn page_keys_belong_to_the_agent_when_it_owns_the_viewport() {
        // None 表示「不归我管」，让它落到普通按键路径送给 agent
        assert!(key_scroll(&own(true, 0, 0, 0), &key(KeyCode::PageUp), 24).is_none());
        assert!(key_scroll(&own(true, 0, 0, 0), &key(KeyCode::End), 24).is_none());
    }

    /// 跟 `wheel_action` 的 `there_is_nothing_to_scroll_when_there_is_no_history`
    /// 是同一条路由规则的两个入口，必须给出同一个答案：没有历史时 dct 不该
    /// 吃掉 PageUp/PageDown。不这样的话，一个刚建的、还没吐出一屏内容的
    /// inline agent 上按 PageUp 会被 dct 悄悄吞掉、什么反应都没有——而滚轮
    /// 在同样的状态下（`wheel_action` 的 `max == 0` 分支）老老实实转发。
    #[test]
    fn page_keys_are_not_scroll_keys_when_there_is_no_history() {
        assert!(key_scroll(&own(false, 0, 0, 0), &key(KeyCode::PageUp), 24).is_none());
        assert!(key_scroll(&own(false, 0, 0, 0), &key(KeyCode::PageDown), 24).is_none());
    }

    #[test]
    fn page_keys_scroll_a_screen_minus_two() {
        let up = key_scroll(&own(false, 500, 0, 0), &key(KeyCode::PageUp), 24).unwrap();
        assert!(matches!(up, ScrollAction::Scroll(22)));
        let down = key_scroll(&own(false, 500, 30, 0), &key(KeyCode::PageDown), 24).unwrap();
        assert!(matches!(down, ScrollAction::Scroll(-22)));
    }

    #[test]
    fn a_tiny_window_still_scrolls_at_least_one_row() {
        let up = key_scroll(&own(false, 500, 0, 0), &key(KeyCode::PageUp), 2).unwrap();
        assert!(matches!(up, ScrollAction::Scroll(1)), "别算出 0 行或负数");
    }

    #[test]
    fn ordinary_keys_are_not_scroll_keys() {
        assert!(key_scroll(&own(false, 500, 10, 0), &key(KeyCode::Char('a')), 24).is_none());
    }

    #[test]
    fn end_with_nothing_scrolled_is_not_a_scroll_key() {
        // offset == 0：已经在底部，没什么可回的。让它落到普通按键路径——
        // 对大多数 agent 来说 End 本来就是「跳到行尾」的编辑键，dct 不该
        // 在什么都没滚的时候把这个键吃掉。
        assert!(key_scroll(&own(false, 500, 0, 0), &key(KeyCode::End), 24).is_none());
    }

    #[test]
    fn end_jumps_all_the_way_down() {
        let a = key_scroll(&own(false, 500, 40, 0), &key(KeyCode::End), 24).unwrap();
        assert!(matches!(a, ScrollAction::Scroll(n) if n == -i32::MAX));
    }

    /// B1 回归测试：一个命令跑完、agent 自己起了个会用鼠标的 pager/TUI，
    /// `agent_owns` 会在 offset 还没归零的时候就翻成真——这时候底栏还挂着
    /// 「按 End 回到底部」，`End` 必须真的被 dct 吃掉，不能落进
    /// `key_to_input` 当成一个普通键发给 agent（那边多半根本不理会，用户
    /// 就被自己屏幕上唯一给出的指令坑在原地）。
    #[test]
    fn end_is_claimed_even_when_the_agent_now_owns_the_screen() {
        let st = own(true, 500, 40, 0);
        let a = key_scroll(&st, &key(KeyCode::End), 24).unwrap();
        assert!(
            matches!(a, ScrollAction::Scroll(n) if n == -i32::MAX),
            "dct 还欠着 40 行没滚回去，agent_owns 翻了也不能让 End 变成死键"
        );
    }

    #[test]
    fn the_hint_says_how_much_is_waiting_below() {
        let st = own(false, 500, 40, 12);
        let h = scroll_hint(&st, Lang::Zh).unwrap();
        assert!(h.contains("12"), "得说清有多少新东西: {h}");
        // 用户正翻着历史、新内容还在堆积，是最想立刻跳回去看最新输出的
        // 时候——光说「有新东西」不说怎么回去，等于只交代了一半。
        assert!(h.contains("End"), "得说清怎么回去: {h}");
        let en = scroll_hint(&st, Lang::En).unwrap();
        assert!(
            !en.is_empty() && en.contains("12") && en.contains("End"),
            "英文版也要说清同一个数字，以及怎么回去: {en}"
        );
    }

    #[test]
    fn the_hint_says_how_to_get_back_when_nothing_is_new() {
        let st = own(false, 500, 40, 0);
        let h = scroll_hint(&st, Lang::Zh).unwrap();
        assert!(h.contains("40"), "得说清翻了多远: {h}");
        assert!(h.contains("End"), "得说清怎么回去: {h}");
        let en = scroll_hint(&st, Lang::En).unwrap();
        assert!(
            en.contains("40") && en.contains("End"),
            "英文版也要说清: {en}"
        );
    }

    #[test]
    fn an_alt_screen_agent_that_ignores_the_mouse_gets_an_explanation() {
        let mut st = own(false, 0, 0, 0);
        st.alt_screen = true;
        let h = scroll_hint(&st, Lang::Zh).expect("这种情况谁都滚不了，必须说一声");
        assert!(!h.contains("End"), "都滚不了了就别提回底部: {h}");
        assert!(
            !h.contains("备用屏") && !h.contains("scrollback"),
            "不能有黑话: {h}"
        );
        let en = scroll_hint(&st, Lang::En).expect("英文版同样得说一声");
        assert!(!en.contains("End"));
        let en_lower = en.to_lowercase();
        assert!(
            !en_lower.contains("scrollback")
                && !en_lower.contains("alt screen")
                && !en_lower.contains("alternate screen")
                && !en_lower.contains("buffer"),
            "英文版也不能有黑话: {en}"
        );
    }

    #[test]
    fn a_fresh_session_with_no_history_says_nothing() {
        assert!(scroll_hint(&own(false, 0, 0, 0), Lang::Zh).is_none());
        assert!(scroll_hint(&own(true, 0, 0, 0), Lang::Zh).is_none());
    }

    /// `handle_key` 端到端地钉住路由：`key_scroll` 说「归我管」的时候，
    /// dct 得真的把它吃掉，不能落进 `key_to_input` 转发给 agent。
    #[test]
    fn a_page_key_is_consumed_silently_when_dct_owns_scrolling() {
        let (mut app, _dir) = App::test_app();
        app.view = View::Attached(1);
        app.scroll = own(false, 500, 0, 0);
        handle_key(&mut app, key(KeyCode::PageUp)).unwrap();
        assert!(
            app.message.text.is_empty(),
            "滚动请求失败要静默，不能每次翻页都报错: {}",
            app.message.text
        );
    }

    /// 反过来：agent 攥着视口时，`key_scroll` 返回 `None`，PageUp 必须落到
    /// 普通按键路径。测试 App 是断连的，这条路径失败了会把原因写进
    /// `app.message`——用这条侧面证明按键确实被转发过去了，不是被
    /// dct 自己悄悄吞掉。
    #[test]
    fn a_page_key_falls_through_to_the_agent_when_it_owns_the_viewport() {
        let (mut app, _dir) = App::test_app();
        app.view = View::Attached(1);
        app.scroll = ScrollState {
            agent_owns: true,
            ..Default::default()
        };
        handle_key(&mut app, key(KeyCode::PageUp)).unwrap();
        assert!(
            !app.message.text.is_empty(),
            "agent 攥着视口时 PageUp 该走普通按键路径，断连了就该跟别的按键一样报错"
        );
    }

    fn mouse_ev(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    #[test]
    fn button_code_maps_left_middle_right_to_zero_one_two() {
        assert_eq!(button_code(MouseButton::Left), 0);
        assert_eq!(button_code(MouseButton::Middle), 1);
        assert_eq!(button_code(MouseButton::Right), 2);
    }

    #[test]
    fn handle_mouse_does_nothing_off_the_attached_view() {
        let (mut app, _dir) = App::test_app();
        app.view = View::Board;
        assert!(!handle_mouse(
            &mut app,
            mouse_ev(MouseEventKind::ScrollUp, 5, 5)
        ));
        assert!(app.message.text.is_empty());
    }

    /// client 是 `None`（`App::test_app` 就是断连的），下面每种可转发的
    /// 事件都会在真正发请求那一步失败——这条测试盯的是那次失败不能像
    /// `handle_key` 里的 `Input` 分支那样反手把错误焊进 `app.message`。
    /// 这是 e0ba1ec 那类 bug 的另一种化身：主循环在 `handle_mouse` 后面
    /// 可能直接跳回循环顶部，跳过了收尾清理，这里设的消息会一直挂到下
    /// 一次按键。
    ///
    /// `agent_owns = true` 是故意的：只有这样滚轮和点击/松开才会真的走到
    /// 发请求那一步（而不是被 `wheel_action`/「不收鼠标的 agent」提前
    /// 挡下），这条测试才对得上「调用失败」这四个字，而不是「压根没调用」。
    /// 顺带验证了 `handle_mouse` 的返回值：真发了请求的返回 `true`，
    /// 纯移动这种从不发请求的返回 `false`。
    #[test]
    fn handle_mouse_never_touches_the_message_even_when_the_call_fails() {
        let (mut app, _dir) = App::test_app();
        app.view = View::Attached(1);
        app.scroll.agent_owns = true;
        app.screen_origin = Some((1, 1));
        for (kind, expect_acted) in [
            (MouseEventKind::ScrollUp, true),
            (MouseEventKind::ScrollDown, true),
            (MouseEventKind::Down(MouseButton::Left), true),
            (MouseEventKind::Up(MouseButton::Left), true),
            (MouseEventKind::Moved, false),
        ] {
            let acted = handle_mouse(&mut app, mouse_ev(kind, 5, 5));
            assert_eq!(acted, expect_acted, "事件是 {kind:?}");
            assert!(
                app.message.text.is_empty(),
                "handle_mouse 不许改 message，事件是 {kind:?}"
            );
        }
    }

    #[test]
    fn a_click_with_no_known_screen_origin_is_dropped_not_guessed() {
        // 还没画过一帧时 `screen_origin` 是 `None`。猜一个边框宽度会在布局
        // 改了之后悄悄点歪；不猜、直接丢，比错误的坐标安全。
        let (mut app, _dir) = App::test_app();
        app.view = View::Attached(1);
        app.scroll.agent_owns = true; // 让点击走到坐标换算那一步，不要提前 return
        app.screen_origin = None;
        assert!(!handle_mouse(
            &mut app,
            mouse_ev(MouseEventKind::Down(MouseButton::Left), 5, 5)
        ));
        assert!(app.message.text.is_empty());
    }

    // ———— 远程会话 ————

    fn remote_session(id: u32, machine: &str) -> SessionInfo {
        SessionInfo {
            dir: "/r/work".into(),
            machine: Some(machine.into()),
            ..session(id, SessionState::Idle)
        }
    }

    /// 远程画面旧过 2 秒：标题那一行右角写「n 秒前」；2 秒以内不写。
    /// 标题里带着那台电脑的名字。
    #[test]
    fn a_stale_remote_screen_says_how_old_it_is() {
        let base = crate::ui::remote::REMOTE_BASE;
        for solid in [false, true] {
            let (mut app, _dir) = App::test_app();
            if solid {
                app.bar = BarTheme::all()
                    .iter()
                    .copied()
                    .find(|t| super::super::bar_style(*t).is_some())
                    .unwrap();
            }
            app.set_sessions(vec![remote_session(base, "mac")]);
            app.view = View::Attached(base);
            let draw_it = |app: &mut App| {
                let mut term =
                    ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 12)).unwrap();
                term.draw(|f| draw(f, f.area(), app)).unwrap();
                screen_text(&term)
            };
            app.remote
                .ages
                .insert(base, std::time::Duration::from_millis(3400));
            let text = draw_it(&mut app);
            assert!(text.contains("3秒前"), "solid={solid}: {text}");
            assert!(text.contains("mac:/r/work"), "solid={solid}: {text}");
            app.remote
                .ages
                .insert(base, std::time::Duration::from_secs(1));
            assert!(!draw_it(&mut app).contains("秒前"), "solid={solid}");
        }
    }

    /// F3 轮转把别的电脑上的会话也算进去：它们就排在看板上本机那几组后面。
    #[test]
    fn f3_rotates_through_remote_sessions_too() {
        let base = crate::ui::remote::REMOTE_BASE;
        let (mut app, _dir) = App::test_app();
        app.remote.peers = vec![("mac".into(), crate::ui::remote::PeerStatus::Online)];
        app.set_sessions(vec![
            session(1, SessionState::Working),
            remote_session(base, "mac"),
        ]);
        app.view = View::Attached(1);
        handle_key(&mut app, key(KeyCode::F(3))).unwrap();
        assert!(
            matches!(app.view, View::Attached(id) if id == base),
            "下一个是 mac 上那个"
        );
        assert_eq!(
            app.current_group().and_then(|g| g.machine.as_deref()),
            Some("mac"),
            "光标跟着进了 mac 那一组"
        );
        handle_key(&mut app, key(KeyCode::F(3))).unwrap();
        assert!(matches!(app.view, View::Attached(1)), "转一圈回到本机");
    }
}
