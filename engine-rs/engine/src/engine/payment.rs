//! Port of app/game/engine/payment.ts: choosing which planets and trade goods
//! to spend on a cost.
use crate::engine::board::{controlled_planets, planet_influence, planet_resources};
use crate::engine::economy::Currency;
use crate::state::{GameState, Payment, PlayerId};
use crate::util::js::locale_compare;

fn value_of(state: &GameState, name: &str, currency: Currency) -> i32 {
    if currency == Currency::Resources {
        planet_resources(state, name)
    } else {
        planet_influence(state, name)
    }
}

fn other_currency(currency: Currency) -> Currency {
    if currency == Currency::Resources {
        Currency::Influence
    } else {
        Currency::Resources
    }
}

/// A payment worth at least `amount`, spending planets that are good at this
/// currency and poor at the other one first, then trade goods for the rest.
pub fn find_payment(state: &GameState, id: PlayerId, amount: i32, currency: Currency) -> Option<Payment> {
    if amount <= 0 {
        return Some(Payment { planets: vec![], trade_goods: 0 });
    }
    let value = |name: &str| value_of(state, name, currency);
    let other = |name: &str| value_of(state, name, other_currency(currency));
    let mut candidates: Vec<String> = controlled_planets(state, id)
        .into_iter()
        .filter(|p| !p.exhausted)
        .map(|p| p.name.clone())
        .filter(|name| value(name) > 0)
        .collect();
    candidates.sort_by(|a, b| {
        ((value(b) - other(b)) - (value(a) - other(a)))
            .cmp(&0)
            .then_with(|| (value(b) - value(a)).cmp(&0))
            .then_with(|| locale_compare(a, b))
    });

    let mut chosen: Vec<String> = Vec::new();
    let mut total = 0;
    for name in candidates {
        if total >= amount {
            break;
        }
        total += value(&name);
        chosen.push(name);
    }
    // Give back planets the payment turned out not to need, smallest first.
    let mut smallest_first = chosen.clone();
    smallest_first.sort_by(|a, b| value(a).cmp(&value(b)));
    for name in smallest_first {
        if total - value(&name) >= amount {
            let index = chosen.iter().position(|c| *c == name).expect("chosen planet");
            chosen.remove(index);
            total -= value(&name);
        }
    }

    let trade_goods = state.players[&id].trade_goods;
    let short = 0.max(amount - total);
    if short > trade_goods {
        return None;
    }
    Some(Payment { planets: chosen, trade_goods: short })
}
