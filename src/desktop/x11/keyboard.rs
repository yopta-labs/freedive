use super::*;
use std::sync::{
    LazyLock,
    atomic::{AtomicU64, Ordering},
};
use x11rb::{
    connection::RequestConnection,
    errors::ReplyError,
    protocol::{
        xkb::{self, ConnectionExt as _},
        xproto::ModMask,
    },
};

static REPEAT_GAP_MS: LazyLock<AtomicU64> = LazyLock::new(|| {
    AtomicU64::new(
        std::env::var("FREEDIVE_X11_REPEAT_KEY_GAP_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(18),
    )
});

impl X11Desktop {
    /// Process-wide XTest text pacing. Zero disables the repeat delay.
    pub fn set_repeat_key_gap_ms(ms: u64) {
        REPEAT_GAP_MS.store(ms, Ordering::Relaxed);
    }
}

fn repeat_gap_ms(previous: Option<u8>, code: u8) -> u64 {
    if previous == Some(code) {
        REPEAT_GAP_MS.load(Ordering::Relaxed)
    } else {
        0
    }
}

const SHIFT: u32 = 0xffe1;
const CAPS_LOCK: u32 = 0xffe5;
const NUM_LOCK: u32 = 0xff7f;
const F8: u32 = 0xffc5;
pub(crate) const ESCAPE: u32 = 0xff1b;
pub(crate) const RETURN: u32 = 0xff0d;
pub(crate) const BACKSPACE: u32 = 0xff08;

fn symbol(key: &str) -> Option<u32> {
    let lower = key.to_ascii_lowercase();
    Some(match lower.as_str() {
        "ctrl" | "control" => 0xffe3,
        "shift" => SHIFT,
        "alt" => 0xffe9,
        "super" | "win" | "meta" | "cmd" => 0xffeb,
        "esc" | "escape" => ESCAPE,
        "enter" | "return" => RETURN,
        "backspace" => BACKSPACE,
        "delete" | "del" => 0xffff,
        "tab" => 0xff09,
        "space" => 0x20,
        "home" => 0xff50,
        "left" | "arrowleft" => 0xff51,
        "up" | "arrowup" => 0xff52,
        "right" | "arrowright" => 0xff53,
        "down" | "arrowdown" => 0xff54,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        "end" => 0xff57,
        "insert" => 0xff63,
        s if s.chars().count() == 1 => char_symbol(s.chars().next()?),
        s if s.starts_with('f') => {
            0xffbd
                + s[1..]
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=24).contains(n))?
        }
        _ => return None,
    })
}

fn char_symbol(ch: char) -> u32 {
    match ch {
        '\r' | '\n' => RETURN,
        '\t' => 0xff09,
        '\u{8}' => BACKSPACE,
        '\u{20}'..='\u{7e}' | '\u{a0}'..='\u{ff}' => ch as u32,
        _ => 0x01000000 | ch as u32,
    }
}

// X11's legacy Cyrillic block is in KOI order, not Unicode order.
const CYRILLIC: &str = concat!(
    "ђѓёєѕіїјљњћќґўџ№ЂЃЁЄЅІЇЈЉЊЋЌҐЎЏ",
    "юабцдефгхийклмнопярстужвьызшэщчъ",
    "ЮАБЦДЕФГХИЙКЛМНОПЯРСТУЖВЬЫЗШЭЩЧЪ"
);

pub(crate) fn symbol_char(sym: u32) -> Option<char> {
    match sym {
        0x20..=0x7e | 0xa0..=0xff | 0x01000000..=0x0110ffff => char::from_u32(sym & 0x00ffffff),
        0x06a1..=0x06ff => CYRILLIC.chars().nth((sym - 0x06a1) as usize),
        _ => None,
    }
}

fn temporary_binding(ch: char, caps: bool) -> XResult<(u32, bool)> {
    if ch.is_ascii_alphabetic() {
        return Ok((
            u32::from(ch.to_ascii_lowercase()),
            ch.is_ascii_uppercase() ^ caps,
        ));
    }
    // У однобуквенных Unicode-привязок Shift не всегда отменяет Caps Lock.
    if caps && ch.is_lowercase() {
        if let Some(i) = CYRILLIC.chars().position(|c| c == ch) {
            return Ok((0x06a1 + i as u32, true));
        }
        if matches!(ch, 'à'..='ö' | 'ø'..='þ') {
            return Ok((char_symbol(ch), true));
        }
        if ch.to_uppercase().ne([ch]) {
            return Err("Turn off Caps Lock before typing this character on X11".into());
        }
    }
    // X11 автоматически заменяет заглавную букву Latin-1 в первом уровне на строчную.
    if matches!(ch, 'À'..='Ö' | 'Ø'..='Þ') {
        return Ok((u32::from(ch) + 32, !caps));
    }
    Ok((char_symbol(ch), false))
}

pub(crate) fn enable_xkb(conn: &RustConnection) -> bool {
    conn.xkb_use_extension(1, 0)
        .is_ok_and(|cookie| cookie.reply().is_ok_and(|reply| reply.supported))
}

fn keysyms(conn: &RustConnection, first: u8, count: u8) -> XResult<Vec<xkb::KeySymMap>> {
    let reply = conn
        .send_trait_request_with_reply(xkb::GetMapRequest {
            device_spec: xkb::ID::USE_CORE_KBD.into(),
            partial: xkb::MapPart::KEY_SYMS,
            first_key_sym: first,
            n_key_syms: count,
            ..Default::default()
        })?
        .reply()?;
    reply.map.syms_rtrn.ok_or_else(|| "XKB keysyms".into())
}

fn levels(key: &xkb::KeySymMap, group: u8) -> &[u32] {
    // One-group keys (including temporary bindings) are shared by all layouts.
    let width = usize::from(key.width);
    let start = if key.syms.len() <= width {
        0
    } else {
        usize::from(group) * width
    };
    key.syms
        .get(start..start + width.min(2))
        .unwrap_or_default()
}

fn lookup_group(
    keys: &[xkb::KeySymMap],
    first: u8,
    active: u8,
    ch: char,
) -> Option<(u8, bool, i16)> {
    let sym = char_symbol(ch);
    let find = |group| {
        keys.iter().enumerate().find_map(|(i, key)| {
            let level = levels(key, group)
                .iter()
                .position(|&s| s == sym || symbol_char(s) == Some(ch))?;
            Some((
                first + i as u8,
                level == 1,
                i16::from(group) - i16::from(active),
            ))
        })
    };
    find(active).or_else(|| (0..4).filter(|&g| g != active).find_map(find))
}

struct Map {
    first: u8,
    reply: xproto::GetKeyboardMappingReply,
}

impl Map {
    fn read(conn: &RustConnection) -> XResult<Self> {
        let first = conn.setup().min_keycode;
        let count = conn.setup().max_keycode - first + 1;
        Ok(Self {
            first,
            reply: conn.get_keyboard_mapping(first, count)?.reply()?,
        })
    }

    fn entries(&self) -> impl DoubleEndedIterator<Item = (u8, &[u32])> {
        self.reply
            .keysyms
            .chunks_exact(usize::from(self.reply.keysyms_per_keycode))
            .enumerate()
            .map(|(i, row)| (self.first + i as u8, row))
    }

    fn row(&self, code: u8) -> Option<&[u32]> {
        let width = usize::from(self.reply.keysyms_per_keycode);
        let index = usize::from(code.checked_sub(self.first)?) * width;
        self.reply
            .keysyms
            .get(index..index + width)
            .filter(|row| !row.is_empty())
    }

    fn safe_locks(&self, modifiers: &[u8]) -> ModMask {
        let width = modifiers.len() / 8;
        let mut allowed = ModMask::default();
        // На нестандартных раскладках Mod2 может быть назначен не только NumLock.
        for (index, mask, symbol) in [(1, ModMask::LOCK, CAPS_LOCK), (4, ModMask::M2, NUM_LOCK)] {
            let codes = &modifiers[index * width..(index + 1) * width];
            if codes.iter().any(|&code| code != 0)
                && codes.iter().all(|&code| {
                    code == 0
                        || self.row(code).is_some_and(|row| {
                            row[0] == symbol && row.iter().all(|&key| key == 0 || key == symbol)
                        })
                })
            {
                allowed |= mask;
            }
        }
        allowed
    }

    fn lookup(&self, symbol: u32) -> Option<(u8, bool)> {
        self.entries().find_map(|(code, row)| {
            if row[0] == symbol {
                Some((code, false))
            } else if row.get(1) == Some(&symbol) {
                Some((code, true))
            } else {
                None
            }
        })
    }
}

/// The core mapping alone does not identify the active XKB group.
enum Layout {
    Core(Map),
    Xkb {
        first: u8,
        group: u8,
        keys: Vec<xkb::KeySymMap>,
        shift: bool,
    },
}

impl Layout {
    fn read(conn: &RustConnection, xkb: bool) -> XResult<Self> {
        if !xkb {
            return Ok(Self::Core(Map::read(conn)?));
        }
        let first = conn.setup().min_keycode;
        let state = conn.xkb_get_state(xkb::ID::USE_CORE_KBD.into())?;
        let keys = keysyms(conn, first, conn.setup().max_keycode - first + 1)?;
        let state = state.reply()?;
        Ok(Self::Xkb {
            first,
            group: state.group.into(),
            keys,
            shift: state.mods.contains(xproto::ModMask::SHIFT),
        })
    }

    fn lookup(&self, sym: u32) -> Option<(u8, bool)> {
        match self {
            Self::Core(map) => map.lookup(sym),
            Self::Xkb {
                first, group, keys, ..
            } => keys.iter().enumerate().find_map(|(i, k)| {
                let level = levels(k, *group).iter().position(|&s| s == sym)?;
                Some((first + i as u8, level == 1))
            }),
        }
    }

    fn strokes(&self, key: &str) -> Result<(Option<u8>, u8), DesktopError> {
        let (code, shifted) = symbol(key)
            .and_then(|sym| self.lookup(sym))
            .ok_or_else(|| DesktopError::InvalidInput(format!("keysym {key}")))?;
        let modifier = if shifted && !matches!(self, Self::Xkb { shift: true, .. }) {
            Some(self.lookup(SHIFT).ok_or_else(|| backend("XK_Shift_L"))?.0)
        } else {
            None
        };
        Ok((modifier, code))
    }
}

#[derive(PartialEq, Eq)]
enum Mapping {
    Core {
        first: u8,
        per_code: u8,
        syms: Vec<u32>,
    },
    Xkb {
        first: u8,
        group: u8,
        keys: Vec<(u8, Vec<u32>)>,
    },
}

impl From<&Layout> for Mapping {
    fn from(layout: &Layout) -> Self {
        match layout {
            Layout::Core(map) => Self::Core {
                first: map.first,
                per_code: map.reply.keysyms_per_keycode,
                syms: map.reply.keysyms.clone(),
            },
            Layout::Xkb {
                first, group, keys, ..
            } => Self::Xkb {
                first: *first,
                group: *group,
                keys: keys.iter().map(|k| (k.width, k.syms.clone())).collect(),
            },
        }
    }
}

pub(super) struct LayoutState {
    pub(super) escape: u8,
    pub(super) f8: Option<u8>,
    mapping: Mapping,
}

impl LayoutState {
    pub(super) fn read(conn: &RustConnection, xkb: bool) -> XResult<Self> {
        let layout = Layout::read(conn, xkb)?;
        Self::from_layout(&layout)
    }

    fn from_layout(layout: &Layout) -> XResult<Self> {
        let escape = layout.lookup(ESCAPE).ok_or("XK_Escape")?.0;
        let f8 = layout
            .lookup(F8)
            .and_then(|(code, shifted)| (!shifted).then_some(code));
        Ok(Self {
            escape,
            f8,
            mapping: Mapping::from(layout),
        })
    }

    pub(super) fn changed(&self, next: &Self) -> bool {
        self.mapping != next.mapping
    }
}

fn send(conn: &RustConnection, code: u8, pressed: bool) -> Result<(), ReplyError> {
    let event = if pressed {
        xproto::KEY_PRESS_EVENT
    } else {
        xproto::KEY_RELEASE_EVENT
    };
    conn.xtest_fake_input(event, code, 0, x11rb::NONE, 0, 0, 0)?
        .check()
}

pub(super) fn key(desktop: &X11Desktop, key: &str, pressed: bool) -> Result<(), DesktopError> {
    let layout = || Layout::read(&desktop.conn, desktop.xkb).map_err(backend);
    key_edge(&desktop.pressed, key, pressed, layout, |code, down| {
        send(&desktop.conn, code, down)
    })
}

fn key_edge(
    ledger: &Mutex<PressedKeys<u8>>,
    key: &str,
    pressed: bool,
    layout: impl FnOnce() -> Result<Layout, DesktopError>,
    mut emit: impl FnMut(u8, bool) -> Result<(), ReplyError>,
) -> Result<(), DesktopError> {
    if !pressed {
        return ledger
            .lock()
            .unwrap()
            .release(key, |code| emit(code, false))
            .map_err(backend);
    }
    let (shift, code) = layout()?.strokes(key)?;
    let mut held = ledger.lock().unwrap();
    if held.held(key) || held.strokes().any(|&c| c == code) {
        return Err(DesktopError::InvalidInput(format!(
            "duplicate keycode {code}"
        )));
    }
    let shift = shift.filter(|s| !held.strokes().any(|c| c == s));
    let mut uncertain = None;
    held.press(key, shift.into_iter().chain([code]), |c, down| {
        if down && let Some(error) = uncertain.take() {
            return Err(error);
        }
        match emit(c, down) {
            // A lost acknowledgement cannot prove that the server rejected
            // the down. Keep its code for rollback or the next release.
            Err(e @ ReplyError::ConnectionError(_)) if down => {
                uncertain = Some(e);
                Ok(())
            }
            result => result,
        }
    })
    .map_err(backend)?;
    uncertain.map_or(Ok(()), |e| Err(backend(e)))
}

fn latch(conn: &RustConnection, delta: i16) -> XResult<()> {
    conn.send_trait_request_without_reply(xkb::LatchLockStateRequest {
        device_spec: xkb::ID::USE_CORE_KBD.into(),
        latch_group: true,
        group_latch: delta as u16,
        ..Default::default()
    })?
    .check()?;
    Ok(())
}

fn tap(conn: &RustConnection, code: u8, delta: i16) -> XResult<()> {
    // A relative latch is consumed by the next key press without changing
    // the user's group lock. Never yield between the latch and that press.
    if delta != 0 {
        latch(conn, delta)?;
    }
    if let Err(e) = send(conn, code, true) {
        if delta != 0 {
            let _ = latch(conn, -delta);
        }
        return Err(e.into());
    }
    Ok(send(conn, code, false)?)
}

type Stroke = (u8, bool, i16);

#[derive(Debug, PartialEq, Eq)]
struct TextState {
    group: u8,
    caps: bool,
}

impl TextState {
    fn read(conn: &RustConnection, root: Window, xkb: bool, locks: ModMask) -> XResult<Self> {
        if xkb {
            let state = conn.xkb_get_state(xkb::ID::USE_CORE_KBD.into())?.reply()?;
            Self::xkb(&state, locks)
        } else {
            Self::core(conn.query_pointer(root)?.reply()?.mask, locks)
        }
    }

    fn xkb(state: &xkb::GetStateReply, locks: ModMask) -> XResult<Self> {
        if state.base_group != 0 || state.latched_group != 0 {
            return Err("X11 keyboard group shift is active".into());
        }
        let mods = state.mods | state.base_mods | state.latched_mods | state.locked_mods;
        Self::checked(state.group.into(), mods, locks)
    }

    fn core(mask: KeyButMask, locks: ModMask) -> XResult<Self> {
        Self::checked(0, ModMask::from(u16::from(mask) & 0xff), locks)
    }

    fn checked(group: u8, mods: ModMask, locks: ModMask) -> XResult<Self> {
        if !locks.contains(mods) {
            return Err("X11 text entry blocked by an active modifier".into());
        }
        Ok(Self {
            group,
            caps: mods.contains(ModMask::LOCK),
        })
    }
}

#[derive(Default)]
struct TextBatch {
    strokes: Vec<Stroke>,
    temporary: Vec<(u32, u8)>,
}

impl TextBatch {
    fn plan(
        text: &mut std::iter::Peekable<std::str::Chars<'_>>,
        available: &[u8],
        caps: bool,
        lookup: impl Fn(char) -> Option<Stroke>,
    ) -> XResult<Self> {
        let mut batch = Self::default();
        while let Some(&ch) = text.peek() {
            let stroke = if let Some(stroke) = lookup(ch) {
                stroke
            } else {
                let (sym, shift) = temporary_binding(ch, caps)?;
                let code = if let Some((_, code)) = batch.temporary.iter().find(|(s, _)| *s == sym)
                {
                    *code
                } else if let Some(&code) = available.get(batch.temporary.len()) {
                    batch.temporary.push((sym, code));
                    code
                } else if batch.strokes.is_empty() {
                    return Err("X11 NoSymbol".into());
                } else {
                    break;
                };
                (code, shift, 0)
            };
            batch.strokes.push(stroke);
            text.next();
        }
        Ok(batch)
    }
}

struct TemporaryKey {
    code: u8,
    row: Vec<u32>,
}

impl TemporaryKey {
    fn remember(&mut self, installed: &Map) {
        // XKB может дополнить строку символами для других уровней раскладки.
        if let Some(row) = installed.row(self.code)
            && row[0] == self.row[0]
        {
            self.row = row.to_vec();
        }
    }

    fn unchanged(&self, current: &Map) -> bool {
        current.row(self.code) == Some(self.row.as_slice())
    }
}

struct TemporaryKeys<'a> {
    conn: &'a RustConnection,
    active: Vec<TemporaryKey>,
    width: u8,
}

impl TemporaryKeys<'_> {
    async fn install(&mut self, bindings: &[(u32, u8)]) -> XResult<()> {
        if bindings.is_empty() {
            return Ok(());
        }
        let current = Map::read(self.conn)?;
        if current.reply.keysyms_per_keycode != self.width
            || bindings.iter().any(|&(_, code)| {
                current
                    .row(code)
                    .is_none_or(|row| row.iter().any(|&v| v != 0))
            })
        {
            return Err("X11 keyboard mapping changed".into());
        }
        let mut pending = Vec::with_capacity(bindings.len());
        for &(sym, code) in bindings {
            let mut row = vec![0; usize::from(self.width)];
            row[0] = sym;
            pending.push(
                self.conn
                    .change_keyboard_mapping(1, code, self.width, &row)?,
            );
            self.active.push(TemporaryKey { code, row });
        }
        // Запрашиваем карту после всей серии, без ожидания ответа между отдельными кодами.
        let installed = Map::read(self.conn)?;
        let mut error = None;
        for (key, request) in self.active.iter_mut().zip(pending) {
            if let Err(e) = request.check() {
                // Неподтверждённую строку нельзя считать своей при откате.
                key.row.clear();
                error = Some(e);
            } else {
                key.remember(&installed);
            }
        }
        if let Some(e) = error {
            return Err(e.into());
        }
        if !self.active.iter().all(|key| key.unchanged(&installed)) {
            return Err("X11 temporary keyboard mapping was not installed".into());
        }
        // Chromium обновляет раскладку после MappingNotify асинхронно.
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        Ok(())
    }

    async fn finish_batch(&mut self) -> XResult<()> {
        if !self.active.is_empty() {
            // Коды должны оставаться действительными до разбора последнего KeyPress клиентом.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            self.restore()?;
        }
        Ok(())
    }

    fn verify(&self) -> XResult<()> {
        if !self.active.is_empty() {
            let current = Map::read(self.conn)?;
            if self.active.iter().any(|key| !key.unchanged(&current)) {
                return Err("X11 temporary keyboard mapping changed during text entry".into());
            }
        }
        Ok(())
    }

    fn restore(&mut self) -> XResult<()> {
        if self.active.is_empty() {
            return Ok(());
        }
        let current = Map::read(self.conn)?;
        let width = current.reply.keysyms_per_keycode;
        let blank = vec![0; usize::from(width)];
        let mut pending = Vec::new();
        for key in self.active.drain(..) {
            if key.unchanged(&current) {
                pending.push(
                    self.conn
                        .change_keyboard_mapping(1, key.code, width, &blank)?,
                );
            }
        }
        for request in pending {
            request.check()?;
        }
        Ok(())
    }
}

impl Drop for TemporaryKeys<'_> {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

pub(super) async fn type_text(conn: &RustConnection, root: Window, text: &str) -> XResult<()> {
    let focus = conn.get_input_focus()?.reply()?.focus;
    if focus <= 1 || focus == root {
        return Err("X11 text entry requires a focused window".into());
    }
    let map = Map::read(conn)?;
    let modifiers = conn.get_modifier_mapping()?.reply()?.keycodes;
    let locks = map.safe_locks(&modifiers);
    let xkb = enable_xkb(conn);
    let initial = TextState::read(conn, root, xkb, locks)?;
    let available: Vec<_> = map
        .entries()
        .rev()
        .filter(|(code, row)| !modifiers.contains(code) && row.iter().all(|&v| v == 0))
        .map(|(code, _)| code)
        .collect();
    let mut temporary = TemporaryKeys {
        conn,
        active: Vec::new(),
        width: map.reply.keysyms_per_keycode,
    };
    let keys = xkb
        .then(|| keysyms(conn, map.first, conn.setup().max_keycode - map.first + 1))
        .transpose()?;
    let lookup = |ch| {
        let (code, shift, delta) = match &keys {
            Some(keys) => lookup_group(keys, map.first, initial.group, ch),
            None => map
                .lookup(char_symbol(ch))
                .map(|(code, shift)| (code, shift, 0)),
        }?;
        (!modifiers.contains(&code)).then_some((
            code,
            shift ^ (ch.is_alphabetic() && initial.caps),
            delta,
        ))
    };
    if initial.caps {
        for ch in text.chars().filter(|ch| ch.is_lowercase()) {
            if let Err(error) = temporary_binding(ch, true)
                && lookup(ch).is_none()
            {
                return Err(error);
            }
        }
    }
    let mut previous = None;
    let mut chars = text.chars().peekable();
    while chars.peek().is_some() {
        let batch = TextBatch::plan(&mut chars, &available, initial.caps, lookup)?;
        temporary.install(&batch.temporary).await?;
        for (index, (code, shift, delta)) in batch.strokes.into_iter().enumerate() {
            let gap = if (1..=4).contains(&index)
                && batch.temporary.iter().any(|&(_, c)| c == code)
                && previous != Some(code)
            {
                8
            } else {
                repeat_gap_ms(previous, code)
            };
            if gap != 0 {
                tokio::time::sleep(std::time::Duration::from_millis(gap)).await;
            }
            let modifier_map = conn.get_modifier_mapping()?;
            temporary.verify()?;
            if TextState::read(conn, root, xkb, locks)? != initial
                || modifier_map.reply()?.keycodes != modifiers
            {
                return Err("X11 keyboard state changed during text entry".into());
            }
            if conn.get_input_focus()?.reply()?.focus != focus {
                return Err("X11 input focus changed during text entry".into());
            }
            previous = Some(code);
            if shift {
                let (modifier, _) = map.lookup(SHIFT).ok_or("XK_Shift_L")?;
                send(conn, modifier, true)?;
                let result = tap(conn, code, delta);
                send(conn, modifier, false)?;
                result?;
            } else {
                tap(conn, code, delta)?;
            }
            tokio::task::yield_now().await;
        }
        temporary.finish_batch().await?;
    }
    Ok(())
}

/// Resolve the key right when the editor receives it, including remapped
/// Unicode keysyms. Only used while the Pill owns keyboard focus.
pub(crate) fn editor_symbol(
    conn: &RustConnection,
    code: u8,
    state: KeyButMask,
    xkb: bool,
) -> XResult<u32> {
    if !xkb {
        let mapping = conn.get_keyboard_mapping(code, 1)?.reply()?;
        return Ok(editor_level(&mapping.keysyms, state));
    }
    // XkbGroupForCoreState: use the group at key-down, even after a latch expires.
    let group = ((u16::from(state) >> 13) & 3) as u8;
    let keys = keysyms(conn, code, 1)?;
    let key = keys.first().ok_or("XKB keysyms")?;
    Ok(editor_level(levels(key, group), state))
}

fn editor_level(row: &[u32], state: KeyButMask) -> u32 {
    let base = row.first().copied().unwrap_or_default();
    let shifted = state.contains(KeyButMask::SHIFT)
        ^ (state.contains(KeyButMask::LOCK) && symbol_char(base).is_some_and(char::is_alphabetic));
    if shifted {
        row.get(1).copied().filter(|&v| v != 0).unwrap_or(base)
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_map(syms: Vec<u32>) -> Map {
        Map {
            first: 8,
            reply: xproto::GetKeyboardMappingReply {
                keysyms_per_keycode: 4,
                keysyms: syms,
                ..Default::default()
            },
        }
    }

    #[test]
    fn text_rejects_held_latched_and_locked_shortcut_modifiers() {
        let locks = ModMask::LOCK | ModMask::M2;
        for mask in [
            ModMask::SHIFT,
            ModMask::CONTROL,
            ModMask::M1,
            ModMask::M3,
            ModMask::M4,
            ModMask::M5,
        ] {
            for state in [
                xkb::GetStateReply {
                    mods: mask | locks,
                    ..Default::default()
                },
                xkb::GetStateReply {
                    base_mods: mask,
                    ..Default::default()
                },
                xkb::GetStateReply {
                    latched_mods: mask,
                    ..Default::default()
                },
                xkb::GetStateReply {
                    locked_mods: mask,
                    ..Default::default()
                },
            ] {
                assert!(TextState::xkb(&state, locks).is_err());
            }
            let core = KeyButMask::from(u16::from(mask)) | KeyButMask::MOD2;
            assert!(TextState::core(core, locks).is_err());
        }
    }

    #[test]
    fn text_allows_caps_and_num_lock_only_on_dedicated_slots() {
        let map = test_map(vec![
            CAPS_LOCK, 0, CAPS_LOCK, 0, NUM_LOCK, 0, 0, 0, 0xffe9, 0, 0, 0,
        ]);
        let mut modifiers = [0; 16];
        modifiers[2] = 8;
        modifiers[8] = 9;
        let locks = map.safe_locks(&modifiers);
        assert_eq!(locks, ModMask::LOCK | ModMask::M2);
        let mut state = xkb::GetStateReply {
            locked_mods: locks,
            group: xkb::Group::M2,
            locked_group: xkb::Group::M2,
            ..Default::default()
        };
        assert_eq!(
            TextState::xkb(&state, locks).unwrap(),
            TextState {
                group: 1,
                caps: true
            }
        );
        state.latched_group = 1;
        assert!(TextState::xkb(&state, locks).is_err());
        let core = KeyButMask::LOCK | KeyButMask::MOD2 | KeyButMask::BUTTON1;
        assert!(TextState::core(core, locks).unwrap().caps);
        modifiers[9] = 10;
        assert!(TextState::core(core, map.safe_locks(&modifiers)).is_err());
        assert!(TextState::core(KeyButMask::default(), map.safe_locks(&[])).is_ok());
    }

    #[test]
    fn temporary_keys_require_the_entire_installed_row_before_tapping_or_restoring() {
        let sym = char_symbol('М');
        let mut key = TemporaryKey {
            code: 8,
            row: vec![sym, 0, 0, 0],
        };
        let mut map = test_map(vec![sym, 0, sym, 0]);
        key.remember(&map);
        assert!(key.unchanged(&map));
        map.reply.keysyms[1] = char_symbol('я');
        assert!(!key.unchanged(&map));
        map.reply.keysyms[1] = 0;
        map.reply.keysyms[0] = char_symbol('к');
        assert!(!key.unchanged(&map));
        assert!(!key.unchanged(&test_map(vec![])));
    }

    #[test]
    fn prepares_distinct_unicode_keys_before_emitting_the_first_stroke() {
        let mut text = "Маяк!я".chars().peekable();
        let lookup = |ch| (ch == '!').then_some((10, true, 0));
        let batch = TextBatch::plan(&mut text, &[248, 230, 222, 219], false, lookup).unwrap();
        assert_eq!(
            batch.temporary,
            "Маяк"
                .chars()
                .map(char_symbol)
                .zip([248, 230, 222, 219])
                .collect::<Vec<_>>()
        );
        assert_eq!(
            batch.strokes,
            [
                (248, false, 0),
                (230, false, 0),
                (222, false, 0),
                (219, false, 0),
                (10, true, 0),
                (222, false, 0),
            ]
        );
        assert_eq!(text.next(), None);
    }

    #[test]
    fn caps_lock_uses_shift_on_case_aware_temporary_keys() {
        let mut text = "МаякЁё".chars().peekable();
        let batch =
            TextBatch::plan(&mut text, &[248, 230, 222, 219, 217, 202], true, |_| None).unwrap();
        for ((ch, (sym, code)), (key, shift, delta)) in
            "МаякЁё".chars().zip(batch.temporary).zip(batch.strokes)
        {
            assert_eq!(symbol_char(sym), Some(ch));
            assert_eq!(key, code);
            assert_eq!(shift, ch.is_lowercase());
            assert_eq!(delta, 0);
            if shift {
                assert!((0x06a1..=0x06ff).contains(&sym));
            }
        }
        assert_eq!(temporary_binding('é', true).unwrap(), (0xe9, true));
        assert_eq!(temporary_binding('É', false).unwrap(), (0xe9, true));
        assert_eq!(temporary_binding('É', true).unwrap(), (0xe9, false));
        assert!(temporary_binding('δ', true).is_err());
        assert!(temporary_binding('δ', false).is_ok());
        assert!(temporary_binding('書', true).is_ok());
    }

    #[test]
    fn temporary_latin_letters_share_one_key_regardless_of_caps_lock() {
        for caps in [false, true] {
            let mut text = "aAa".chars().peekable();
            let batch = TextBatch::plan(&mut text, &[248], caps, |_| None).unwrap();
            assert_eq!(batch.temporary, [(u32::from('a'), 248)]);
            assert_eq!(
                batch.strokes,
                [(248, caps, 0), (248, !caps, 0), (248, caps, 0)]
            );
            assert_eq!(text.next(), None);
        }
    }

    #[test]
    fn exhausted_spare_codes_split_without_skipping_or_duplicating_a_letter() {
        let mut text = "Дом".chars().peekable();
        let first = TextBatch::plan(&mut text, &[248, 230], false, |_| None).unwrap();
        assert_eq!(first.strokes.len(), 2);
        assert_eq!(text.peek(), Some(&'м'));
        assert!(TextBatch::plan(&mut text, &[], false, |_| None).is_err());
        let last = TextBatch::plan(&mut text, &[248, 230], false, |_| None).unwrap();
        assert_eq!(last.temporary, [(char_symbol('м'), 248)]);
        assert_eq!(text.next(), None);
    }

    fn layout(first: u8) -> Result<Layout, DesktopError> {
        Ok(Layout::Core(Map {
            first,
            reply: xproto::GetKeyboardMappingReply {
                keysyms_per_keycode: 2,
                keysyms: vec![SHIFT, 0, '1' as u32, '!' as u32],
                ..Default::default()
            },
        }))
    }

    #[test]
    fn release_uses_the_original_key_and_modifier_after_remapping() {
        let ledger = Mutex::default();
        let mut sent = Vec::new();
        let mut send = |code, down| {
            sent.push((code, down));
            Ok(())
        };
        key_edge(&ledger, "!", true, || layout(50), &mut send).unwrap();
        assert_eq!(layout(70).unwrap().strokes("!").unwrap(), (Some(70), 71));
        key_edge(
            &ledger,
            "!",
            false,
            || panic!("up queried the map"),
            &mut send,
        )
        .unwrap();
        assert_eq!(sent, [(50, true), (51, true), (51, false), (50, false)]);
        assert!(!ledger.lock().unwrap().held("!"));
    }

    #[test]
    fn failed_rollback_and_uncertain_down_remain_releasable() {
        use x11rb::errors::ConnectionError;
        let lost = || ReplyError::ConnectionError(ConnectionError::UnknownError);
        let ledger = Mutex::default();
        let mut attempts = Vec::new();
        let result = key_edge(
            &ledger,
            "!",
            true,
            || layout(50),
            |code, down| {
                attempts.push((code, down));
                Err(lost())
            },
        );
        assert!(result.is_err());
        assert_eq!(attempts, [(50, true), (50, false)]);
        assert!(ledger.lock().unwrap().held("!"));
        let up = |code, down| {
            assert_eq!((code, down), (50, false));
            Ok(())
        };
        key_edge(&ledger, "!", false, || layout(70), up).unwrap();
        assert!(!ledger.lock().unwrap().held("!"));

        assert!(key_edge(&ledger, "1", true, || layout(50), |_, _| Err(lost())).is_err());
        assert!(ledger.lock().unwrap().held("1"));
        assert!(key_edge(&ledger, "1", false, || layout(70), |_, _| Err(lost())).is_err());
        assert!(ledger.lock().unwrap().held("1"));
        key_edge(
            &ledger,
            "1",
            false,
            || layout(70),
            |code, down| {
                assert_eq!((code, down), (51, false));
                Ok(())
            },
        )
        .unwrap();
        assert!(!ledger.lock().unwrap().held("1"));
    }

    #[test]
    fn pacing_only_applies_to_adjacent_equal_keycodes() {
        assert_eq!(repeat_gap_ms(None, 38), 0);
        assert_eq!(repeat_gap_ms(Some(37), 38), 0);
        assert_eq!(
            repeat_gap_ms(Some(38), 38),
            REPEAT_GAP_MS.load(Ordering::Relaxed)
        );
    }

    #[test]
    fn unicode_uses_x11_keysym_encoding() {
        assert_eq!(symbol("CTRL"), Some(0xffe3));
        assert_eq!(symbol("F12"), Some(0xffc9));
        assert_eq!(symbol("F25"), None);
        assert_eq!(char_symbol('é'), 0xe9);
        assert_eq!(char_symbol('界'), 0x0100754c);
    }

    #[test]
    fn xkb_group_stride_skips_altgr_levels_and_prefers_the_active_layout() {
        let keys = [xkb::KeySymMap {
            width: 4,
            group_info: 3,
            syms: vec![
                0x60, 0x7e, 0x06a3, 0x06b3, 0x06a3, 0x06b3, 0, 0, 0x60, 0x7e, 0, 0,
            ],
            ..Default::default()
        }];
        assert_eq!(lookup_group(&keys, 49, 0, 'ё'), Some((49, false, 1)));
        assert_eq!(lookup_group(&keys, 49, 2, 'Ё'), Some((49, true, -1)));
        assert_eq!(lookup_group(&keys, 49, 2, '~'), Some((49, true, 0)));
        assert_eq!(lookup_group(&keys, 49, 2, '界'), None);
        let ru = levels(&keys[0], 1);
        for (state, expected) in [
            (KeyButMask::default(), 'ё'),
            (KeyButMask::SHIFT, 'Ё'),
            (KeyButMask::LOCK, 'Ё'),
            (KeyButMask::LOCK | KeyButMask::SHIFT, 'ё'),
        ] {
            assert_eq!(symbol_char(editor_level(ru, state)), Some(expected));
        }
    }

    #[test]
    fn layout_state_ignores_shift_press_and_detects_group_or_remap_changes() {
        let state = |group, syms: Vec<u32>, shift| {
            LayoutState::from_layout(&Layout::Xkb {
                first: 9,
                group,
                keys: vec![
                    xkb::KeySymMap {
                        width: 1,
                        syms: vec![ESCAPE],
                        ..Default::default()
                    },
                    xkb::KeySymMap {
                        width: 1,
                        syms,
                        ..Default::default()
                    },
                ],
                shift,
            })
            .unwrap()
        };
        let base = state(0, vec![b'a' as u32], false);
        assert!(!base.changed(&state(0, vec![b'a' as u32], true)));
        assert!(base.changed(&state(1, vec![b'a' as u32], false)));
        assert!(base.changed(&state(0, vec![b'b' as u32], false)));
    }
}
