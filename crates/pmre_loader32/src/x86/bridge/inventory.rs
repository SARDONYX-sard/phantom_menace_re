//! Inventory for the verified Japanese build. All callbacks run on the game thread.
use super::super::{input, log::log};
use super::{STATE, get, set, va};
use std::cell::Cell;

// The active status entry holds HP, equipment and 13 weapon slots. The
// remaining six bytes hold a copy of the inventory flags on character switch.
pub(super) fn current() -> Option<u32> {
    let offset = get(0x86fd3c).wrapping_sub(va(0x86fd60));
    (offset.is_multiple_of(76) && offset / 76 < 4).then(|| 0x86fd60u32.wrapping_add(offset))
}

// IDs 8 and 12 are unused bubble placeholders. The saber requires a Jedi model.
const WEAPONS: [(u32, u32); 10] = [
    (1, 1),
    (2, 9999),
    (3, 9999),
    (4, 9999),
    (5, 9999),
    (6, 9999),
    (7, 9999),
    (9, 1),
    (10, 9999),
    (11, 9999),
];
const ITEMS: u64 = (1 << 34) - 1;
const SLOTS: u32 = 16;

// The inventory menu reads bits 51..=84 of the script flags. Leave the
// surrounding mission flags untouched, including the first 19 bits here.
fn words() -> u64 {
    u64::from(get(0x8842c4)) | (u64::from(get(0x8842c8)) << 32)
}

fn items() -> u64 {
    (words() >> 19) & ITEMS
}

const fn replace_items(original: u64, value: u64) -> u64 {
    (original & !(ITEMS << 19)) | ((value & ITEMS) << 19)
}

fn write_items(value: u64) {
    let next = replace_items(words(), value);
    set(0x8842c4, next as u32);
    set(0x8842c8, (next >> 32) as u32);
}

pub(super) fn grant(line: &[u8; 32]) -> bool {
    let code = line.split(|&ch| ch == 0).next().unwrap_or_default();
    let (weapons, goods) = match code {
        b"giveall" => (true, true),
        b"allweapons" => (true, false),
        b"allitems" => (false, true),
        _ => return false,
    };
    let Some(status) = current().filter(|_| get(STATE) == 2) else {
        return true;
    };
    if weapons {
        for (id, amount) in WEAPONS {
            if id == 1 && get(0x86fd40) >= 2 {
                continue;
            }
            let held = get(status.wrapping_add(16).wrapping_add(id.wrapping_mul(4)));
            let extra = amount.saturating_sub(held);
            if extra != 0 {
                invoke!(0x459dff, id, extra);
            }
        }
    }
    if goods {
        write_items(ITEMS);
    }
    // Show the original grant message without touching the shared cheat counter.
    invoke!(0x43dcd1, 0x25, 4.0f32.to_bits());
    log!(
        "inventory: weapons={weapons} items={} counter={}",
        items().count_ones(),
        get(0x8756bc)
    );
    true
}

fn page_mask(mut owned: u64, page: u32) -> u64 {
    let mut mask = 0;
    for n in 0..owned.count_ones() {
        let bit = 1u64 << owned.trailing_zeros();
        if n / SLOTS == page {
            mask |= bit;
        }
        owned ^= bit;
    }
    mask
}

thread_local! {
    static FULL: Cell<Option<u64>> = const { Cell::new(None) };
    static PAGE: Cell<u32> = const { Cell::new(0) };
    static HELD: Cell<bool> = const { Cell::new(false) };
}

// The native loop scans 34 bits but has storage for only 16 menu records.
// These calls bracket just that loop (no game update occurs in between).
pub(super) extern "C" fn before_list(arg: u32) -> u32 {
    super::subtitles::clear();
    let result = invoke!(0x4465a4, arg);
    let owned = items();
    PAGE.set(0);
    HELD.set(false);
    if owned.count_ones() > SLOTS {
        FULL.set(Some(owned));
        write_items(page_mask(owned, 0));
    }
    result
}

pub(super) extern "C" fn after_list(arg: u32) -> u32 {
    if let Some(owned) = FULL.take() {
        write_items(owned);
        log!(
            "inventory: displaying page 1 of {}",
            owned.count_ones().div_ceil(SLOTS)
        );
    }
    invoke!(0x462bdf, arg)
}

fn browse() {
    let owned = items();
    let pages = owned.count_ones().div_ceil(SLOTS);
    if pages <= 1 {
        return;
    }
    let Some(next) = page_press() else {
        return;
    };
    let page = if next {
        PAGE.get().wrapping_add(1).checked_rem(pages).unwrap_or(0)
    } else {
        PAGE.get()
            .checked_sub(1)
            .unwrap_or_else(|| pages.saturating_sub(1))
    };
    PAGE.set(page);
    let mut visible = page_mask(owned, page);
    for i in 0..SLOTS {
        let icon = if visible == 0 {
            u32::MAX
        } else {
            let id = visible.trailing_zeros();
            visible ^= 1u64 << id;
            id
        };
        set(0x4b2dacu32.wrapping_add(i.wrapping_mul(56)), icon);
    }
    log!(
        "inventory: displaying page {} of {pages}",
        page.saturating_add(1)
    );
}

fn page_press() -> Option<bool> {
    let keys = input::keyboard_state();
    let (prev, next) = (keys[0xc9] != 0, keys[0xd1] != 0);
    (!HELD.replace(prev || next) && prev != next).then_some(next)
}

// The weapon screen owns a separate nested menu loop. Keep its six
// original slots and their order, then expose the other owned weapons.
#[derive(Default)]
struct Weapons {
    pages: [[u32; 6]; 2],
    page: usize,
    labels: [[u8; 5]; 6],
}
thread_local! {
    static LIST: std::cell::RefCell<Weapons> = std::cell::RefCell::default();
}

pub(super) extern "C" fn weapons() -> u32 {
    LIST.set(Weapons::default());
    HELD.set(false);
    invoke!(0x443cac)
}

fn weapon_page() {
    let Some(status) = current() else { return };
    LIST.with_borrow_mut(|list| {
        if list.pages[0] == [0; 6] {
            for (slot, id) in list.pages[0].iter_mut().enumerate() {
                *id = invoke!(0x45db51, 4u32.wrapping_add(slot as u32)).wrapping_add(1);
            }
            let [first, second] = &mut list.pages;
            for (dst, id) in second.iter_mut().zip(
                WEAPONS
                    .iter()
                    .map(|w| w.0)
                    .filter(|&id| !first.contains(&id) && amount(status, id) > 0),
            ) {
                *dst = id;
            }
        }
        if list.pages[1][0] == 0 || page_press().is_none() {
            return;
        }
        list.page ^= 1;
        for (slot, &id) in list.pages[list.page].iter().enumerate() {
            let count = amount(status, id).min(9999);
            let icon = 4u32.wrapping_add(slot as u32);
            let label = 10u32.wrapping_add(slot as u32);
            invoke!(0x45db6e, icon, id.wrapping_sub(1));
            if id != 0 && !matches!(id, 1 | 9) {
                // The game keeps this C string by reference until the next page.
                let buf = &mut list.labels[slot];
                buf.fill(0);
                let _ = std::io::Write::write_fmt(&mut &mut buf[..4], format_args!("{count}"));
                invoke!(0x4624a5, label, buf.as_ptr() as u32);
                invoke!(0x45e8b2, label, 1);
            } else {
                invoke!(0x45e8b2, label, 0);
            }
        }
        log!(
            "inventory: weapon page {} {:?}",
            list.page.saturating_add(1),
            list.pages[list.page]
        );
    });
}

fn amount(status: u32, id: u32) -> u32 {
    if !(1..=12).contains(&id) {
        return 0;
    }
    get(status.wrapping_add(16).wrapping_add(id.wrapping_mul(4)))
}

pub(super) extern "C" fn weapon_frame() -> u32 {
    weapon_page();
    invoke!(0x43ea72)
}
pub(super) extern "C" fn paused_weapon_frame() -> u32 {
    weapon_page();
    invoke!(0x45f4a9)
}

pub(super) extern "C" fn frame() -> u32 {
    browse();
    invoke!(0x43ea72)
}

pub(super) extern "C" fn paused_frame() -> u32 {
    browse();
    invoke!(0x45f4a9)
}

// Repeat grants preserve unrelated flags.
const _: () = {
    const fn check(original: u64) {
        let full = replace_items(original, ITEMS);
        assert!(full == original | (ITEMS << 19));
        assert!(replace_items(full, ITEMS) == full);
        assert!(replace_items(full, original >> 19) == original);
    }
    check(0);
    check(u64::MAX);
    check(0xdeadbeef12345678);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_pages_cover_each_item_once() {
        for owned in [ITEMS, ITEMS & 0x3aaaaaaab, 0xffff, 0] {
            let mut seen = 0;
            for page in 0..3 {
                let mask = page_mask(owned, page);
                assert!(mask.count_ones() <= SLOTS);
                assert_eq!(mask & seen, 0);
                seen |= mask;
            }
            assert_eq!(seen, owned);
        }
    }
}
