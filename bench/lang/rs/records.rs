//! Update a record that holds a list, a list of records, and call a closure that
//! captures a list, as `bench/lang/rift/records.rift`.

struct Account {
    #[allow(dead_code)]
    id: i64,
    balance: i64,
    history: Vec<i64>,
}

fn main() {
    let modulus: i64 = 1_000_000_007;
    let steps: i64 = 1_000_000;
    let count: i64 = 1000;
    let updates: i64 = 200_000;
    let calls: i64 = 1_000_000;

    let mut acct = Account { id: 1, balance: 0, history: Vec::new() };
    for i in 0..steps {
        let d = (i * 7 + 3) % 1000;
        acct.balance = (acct.balance + d) % modulus;
        acct.history.push(d);
    }

    let mut accounts: Vec<Account> = Vec::new();
    for i in 0..count {
        accounts.push(Account { id: i, balance: i, history: Vec::new() });
    }
    for i in 0..updates {
        let a = &mut accounts[(i % count) as usize];
        a.balance = (a.balance + i) % modulus;
        a.history.push(i % 1000);
    }
    let mut accounts_sum: i64 = 0;
    for a in &accounts {
        accounts_sum = (accounts_sum + a.balance + a.history.len() as i64) % modulus;
    }

    let table: Vec<i64> = (0..1000i64).map(|x| x * x % 1000).collect();
    let lookup = |i: i64| -> i64 { table[(i % 1000) as usize] + i % 7 };
    let mut grown: Vec<i64> = Vec::new();
    for i in 0..calls {
        grown.push(lookup(i));
    }
    let grown_sum = grown.iter().fold(0, |total, &x| (total + x) % modulus);

    let scaled: Vec<i64> = acct.history.iter().map(|&x| (x * 3 + 1) % modulus).collect();
    let folded = scaled.iter().fold(7, |total, &x| (total * 31 + x) % modulus);

    println!(
        "{} {} {} {} {}",
        acct.balance,
        acct.history.len(),
        accounts_sum,
        folded,
        grown_sum
    );
}
