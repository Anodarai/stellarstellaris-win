//! A country's income high water mark (`budget = { income_high_water_mark = { current length
//! history } }`), kept at the end of each month. Written in Rust from the start: no Lua twin.
//!
//! `CCountryBudget::EndMonthlyUpdate` (4.5.2 GOG `140acdf60`) sums the month's income, every
//! standard category and every trade category, into one table per resource, applies the month
//! (`CEconomyCountryModule::AddResources`), then `CResourceHighWaterMark::Update` (`140ace7e0`):
//!
//! - `current` takes, resource by resource, the larger of itself and the month's income;
//! - `length` goes up by one; when it reaches `HIGH_WATER_MARK_MONTHS` (12), `current` goes to
//!   the front of `history` (a deque, written front first as `resources = { }`), the back is
//!   dropped while `history` holds `HIGH_WATER_MARK_HISTORY` (2) or more, `length` goes back to 0
//!   and `current` to zero;
//! - the cached maximum over the history (`RecalcCache`) is not saved and not kept here.
//!
//! The table is the game's fixed resource table: every resource, written in the database's order
//! (the strategic resources by file and line), a zero left out [I: the save's tables hold no
//! zeros]. Values keep the 5 decimals of the game's fixed point.
//!
//! The part `economy.high_water_mark(country, income, resources, months, history)`: `income` the
//! month's `{ category = { resource = value } }`, `resources` the names in order; called by
//! `engine.economy`'s monthly step for each country with a budget.

use std::collections::HashMap;

use crate::port::Registry;
use crate::world::{Block, Token, Value, World};

pub fn register(r: &mut Registry) {
    r.function(
        "economy.high_water_mark",
        "a country's income high water mark at the month's end (CResourceHighWaterMark::Update)",
        |cx, args| {
            let mut it = args.into_iter();
            let country = match it.next() {
                Some(mlua::Value::Integer(n)) => n as u32,
                Some(mlua::Value::Number(n)) => n as u32,
                _ => return Err(mlua::Error::RuntimeError("economy.high_water_mark(country, income, resources, months, history)".into())),
            };
            let income = match it.next() {
                Some(mlua::Value::Table(t)) => sum_income(&t)?,
                _ => HashMap::new(),
            };
            let resources: Vec<String> = match it.next() {
                Some(mlua::Value::Table(t)) => t.sequence_values::<String>().collect::<mlua::Result<_>>()?,
                _ => return Err(mlua::Error::RuntimeError("economy.high_water_mark: no resources".into())),
            };
            let num = |v: Option<mlua::Value>, d: u32| match v {
                Some(mlua::Value::Integer(n)) => n as u32,
                Some(mlua::Value::Number(n)) => n as u32,
                _ => d,
            };
            let months = num(it.next(), 12);
            let history = num(it.next(), 2);
            let Some(c) = cx.world.object("country", country) else { return Ok(mlua::MultiValue::new()) };
            update(cx.world, c, &income, &resources, months, history).map_err(|e| mlua::Error::RuntimeError(format!("economy.high_water_mark: {e}")))?;
            Ok(mlua::MultiValue::new())
        },
    );
}

/// The month's income summed over its categories.
fn sum_income(t: &mlua::Table) -> mlua::Result<HashMap<String, f64>> {
    let mut out = HashMap::new();
    for pair in t.clone().pairs::<mlua::Value, mlua::Table>() {
        let (_, cat) = pair?;
        for pair in cat.pairs::<String, f64>() {
            let (r, v) = pair?;
            *out.entry(r).or_insert(0.0) += v;
        }
    }
    Ok(out)
}

/// The game's fixed point: 5 decimals.
fn fixed(v: f64) -> f64 {
    (v * 100000.0 + 0.5).floor() / 100000.0
}

/// A resource table's values by name.
fn read_table(w: &World, b: Block) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    for (k, e) in w.statements(b) {
        if let Some(v) = w.text_number(e) {
            out.insert(w.str(k).into_owned(), v);
        }
    }
    out
}

/// A resource table written: the non-zero values in the resources' order.
fn write_table(w: &World, b: Block, values: &HashMap<String, f64>, resources: &[String]) -> crate::world::Result<()> {
    w.clear(b);
    for r in resources {
        let v = fixed(values.get(r).copied().unwrap_or(0.0));
        if v != 0.0 {
            w.append(b, r, Token::Num(v), false)?;
        }
    }
    Ok(())
}

fn update(w: &World, country: Block, income: &HashMap<String, f64>, resources: &[String], months: u32, history: u32) -> crate::world::Result<()> {
    let hwm = w.child(w.child(country, "budget")?, "income_high_water_mark")?;
    let cur_b = w.child(hwm, "current")?;
    let mut current = read_table(w, cur_b);
    for r in resources {
        let i = income.get(r).copied().unwrap_or(0.0);
        let c = current.entry(r.clone()).or_insert(0.0);
        if i > *c {
            *c = i;
        }
    }
    let mut length = match w.field(hwm, "length") {
        Some(Value::Num(n)) => n as u32,
        _ => 0,
    } + 1;
    if length >= months {
        let hist = w.child(hwm, "history")?;
        let entry = w.new_block(resources.len() as u32)?;
        write_table(w, entry, &current, resources)?;
        w.insert_child(hist, 1, "resources", entry)?;
        while w.count(hist) >= history && w.count(hist) > 0 {
            w.remove_pos(hist, w.count(hist));
        }
        length = 0;
        current.clear();
    }
    write_table(w, cur_b, &current, resources)?;
    w.set(hwm, "length", Token::Num(length as f64))?;
    // (written even when empty: `history = { }`)
    w.child(hwm, "history")?;
    Ok(())
}
