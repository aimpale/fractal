use billing::charge_mod::charge as pay;

fn main() {
    let a = pay(10);
    let b = billing::charge_now(5);
    let c = billing::bill!(7);
    // NOTE: charge is mentioned here only in a comment
    let card = billing::Card;
    let d = card.charge();
    println!("{a} {b} {c} {d}");
}
