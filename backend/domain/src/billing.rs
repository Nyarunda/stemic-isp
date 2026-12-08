//! Pure billing rules from the approved Phase 6B design: calendar-month
//! periods with a kept anchor day, tax, unused-time refunds, settlement
//! order and the choice of settlements a payment reversal must unwind.
//! No I/O, no clock, no database. Amounts are integer minor units.
//! Everything here is a calculation; the database and the journal remain the
//! authority for what was actually posted.

/// A calendar date in the ISP's time zone. Valid dates only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    year: i32,
    month: u8,
    day: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BillingError {
    InvalidDate,
    InvalidAnchor,
    InvalidMonths,
    InvalidRate,
    InvalidAmount,
    InvalidDays,
    Overflow,
    /// The wallet cannot cover the reversal even after unwinding every
    /// later settlement. Carries the missing amount.
    Shortfall(i64),
}

pub fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub fn days_in_month(year: i32, month: u8) -> Option<u8> {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 => Some(if is_leap_year(year) { 29 } else { 28 }),
        _ => None,
    }
}

impl Date {
    pub fn new(year: i32, month: u8, day: u8) -> Result<Self, BillingError> {
        let max = days_in_month(year, month).ok_or(BillingError::InvalidDate)?;
        if !(1..=9999).contains(&year) || day == 0 || day > max {
            return Err(BillingError::InvalidDate);
        }
        Ok(Self { year, month, day })
    }

    pub fn year(self) -> i32 {
        self.year
    }

    pub fn month(self) -> u8 {
        self.month
    }

    pub fn day(self) -> u8 {
        self.day
    }

    /// Days since 1970-01-01 (civil-calendar algorithm, proleptic Gregorian).
    pub fn to_days(self) -> i64 {
        let y = i64::from(self.year) - i64::from(self.month <= 2);
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let mp = (i64::from(self.month) + 9) % 12;
        let doy = (153 * mp + 2) / 5 + i64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// Whole days from `self` to `later` (negative if `later` is earlier).
    pub fn days_until(self, later: Date) -> i64 {
        later.to_days() - self.to_days()
    }
}

/// The date a period of `months` months starting on `start` ends on, keeping
/// the anchor day: an anchor of 31 gives the last day of a shorter month and
/// returns to the 31st afterwards. `anchor_day` is the day the subscription
/// renews on (1 to 31); the start's own day is used for the first period.
pub fn period_end(start: Date, months: u8, anchor_day: u8) -> Result<Date, BillingError> {
    if !(1..=31).contains(&anchor_day) {
        return Err(BillingError::InvalidAnchor);
    }
    if !(1..=12).contains(&months) {
        return Err(BillingError::InvalidMonths);
    }
    let index = i64::from(start.year) * 12 + i64::from(start.month) - 1 + i64::from(months);
    let year = i32::try_from(index.div_euclid(12)).map_err(|_| BillingError::Overflow)?;
    let month = u8::try_from(index.rem_euclid(12) + 1).map_err(|_| BillingError::Overflow)?;
    let max = days_in_month(year, month).ok_or(BillingError::InvalidDate)?;
    Date::new(year, month, anchor_day.min(max))
}

/// Start of a settled period: an early renewal extends from the end of the
/// latest effective period; a renewal after expiry (or a first period)
/// starts when the settlement happens. Instants only need ordering.
pub fn period_start<T: Ord + Copy>(settled_at: T, latest_effective_end: Option<T>) -> T {
    match latest_effective_end {
        Some(end) if end > settled_at => end,
        _ => settled_at,
    }
}

const MAX_RATE_BP: i64 = 5_000;

fn check_amount(minor: i64) -> Result<i128, BillingError> {
    if minor < 0 {
        return Err(BillingError::InvalidAmount);
    }
    Ok(i128::from(minor))
}

fn check_rate(rate_bp: i64) -> Result<i128, BillingError> {
    if !(0..=MAX_RATE_BP).contains(&rate_bp) {
        return Err(BillingError::InvalidRate);
    }
    Ok(i128::from(rate_bp))
}

fn half_up(numerator: i128, denominator: i128) -> i128 {
    (2 * numerator + denominator) / (2 * denominator)
}

fn to_i64(value: i128) -> Result<i64, BillingError> {
    i64::try_from(value).map_err(|_| BillingError::Overflow)
}

/// The three amounts of an invoice. `gross = net + tax`, always.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Amounts {
    pub net_minor: i64,
    pub tax_minor: i64,
    pub gross_minor: i64,
}

/// Plan price is the gross; tax is the part of it that is tax.
pub fn tax_inclusive(gross_minor: i64, rate_bp: i64) -> Result<Amounts, BillingError> {
    let gross = check_amount(gross_minor)?;
    let rate = check_rate(rate_bp)?;
    let tax = half_up(gross * rate, 10_000 + rate);
    Ok(Amounts {
        net_minor: to_i64(gross - tax)?,
        tax_minor: to_i64(tax)?,
        gross_minor,
    })
}

/// Plan price is the net; tax is added on top.
pub fn tax_exclusive(net_minor: i64, rate_bp: i64) -> Result<Amounts, BillingError> {
    let net = check_amount(net_minor)?;
    let rate = check_rate(rate_bp)?;
    let tax = half_up(net * rate, 10_000);
    Ok(Amounts {
        net_minor,
        tax_minor: to_i64(tax)?,
        gross_minor: to_i64(net + tax)?,
    })
}

/// No tax configured.
pub fn tax_none(price_minor: i64) -> Result<Amounts, BillingError> {
    check_amount(price_minor)?;
    Ok(Amounts {
        net_minor: price_minor,
        tax_minor: 0,
        gross_minor: price_minor,
    })
}

/// A prorated wallet credit for unused whole days.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refund {
    pub credit_minor: i64,
    pub tax_part_minor: i64,
    pub net_part_minor: i64,
}

/// `credit = floor(gross * remaining_days / period_days)`, never more than
/// what is left of the settlement (`gross - already_refunded`). The tax part
/// follows the settlement's own tax share, rounded down; the rest is revenue.
pub fn prorate_refund(
    settled_gross_minor: i64,
    settled_tax_minor: i64,
    already_refunded_minor: i64,
    remaining_days: i64,
    period_days: i64,
) -> Result<Refund, BillingError> {
    let gross = check_amount(settled_gross_minor)?;
    let tax = check_amount(settled_tax_minor)?;
    let refunded = check_amount(already_refunded_minor)?;
    if period_days <= 0 || remaining_days < 0 || remaining_days > period_days {
        return Err(BillingError::InvalidDays);
    }
    if tax > gross || refunded > gross {
        return Err(BillingError::InvalidAmount);
    }
    let prorated = gross * i128::from(remaining_days) / i128::from(period_days);
    let credit = prorated.min(gross - refunded);
    let tax_part = if gross == 0 { 0 } else { tax * credit / gross };
    Ok(Refund {
        credit_minor: to_i64(credit)?,
        tax_part_minor: to_i64(tax_part)?,
        net_part_minor: to_i64(credit - tax_part)?,
    })
}

/// How many open invoices (oldest first) the wallet settles. An invoice is
/// never part-paid and the loop stops at the first one it cannot cover, so
/// a later, cheaper invoice never jumps the queue. Returns the count and the
/// balance left.
pub fn plan_settlements(
    balance_minor: i64,
    open_invoices_oldest_first: &[i64],
) -> Result<(usize, i64), BillingError> {
    let mut balance = check_amount(balance_minor)?;
    let mut settled = 0;
    for gross in open_invoices_oldest_first {
        let gross = check_amount(*gross)?;
        if gross > balance {
            break;
        }
        balance -= gross;
        settled += 1;
    }
    Ok((settled, to_i64(balance)?))
}

/// Which later settlements (newest first, each with its remaining value:
/// `gross - refunded`) must be unwound before a payment of `payment_minor`
/// can be debited without the wallet going negative. Returns how many to
/// unwind, or the shortfall if even all of them are not enough.
pub fn plan_reversal(
    balance_minor: i64,
    payment_minor: i64,
    later_settlements_newest_first: &[i64],
) -> Result<usize, BillingError> {
    let mut available = check_amount(balance_minor)?;
    let needed = check_amount(payment_minor)?;
    let mut unwound = 0;
    for remaining in later_settlements_newest_first {
        if available >= needed {
            break;
        }
        available += check_amount(*remaining)?;
        unwound += 1;
    }
    if available < needed {
        return Err(BillingError::Shortfall(to_i64(needed - available)?));
    }
    Ok(unwound)
}

/// Largest single payment or adjustment the schema accepts (minor units).
pub const MAX_MONEY_MINOR: i64 = 1_000_000_000_000;

/// How staff-recorded payments map to the asset account that receives them.
/// Cash and "other" go to the cash account until they are banked.
pub fn payment_asset_code(method: &str) -> Option<&'static str> {
    match method {
        "cash" | "other" => Some("1010"),
        "mpesa" => Some("1020"),
        "bank" => Some("1030"),
        _ => None,
    }
}

/// M-Pesa and bank payments are traceable only by their receipt or
/// transaction reference, so staff must give one. Cash may omit it.
pub fn payment_needs_reference(method: &str) -> bool {
    matches!(method, "mpesa" | "bank")
}

/// A receipt reference as typed: trimmed, 1 to 100 printable characters.
pub fn clean_reference(input: &str) -> Option<String> {
    let value = input.trim();
    if value.is_empty() || value.chars().count() > 100 || value.chars().any(char::is_control) {
        None
    } else {
        Some(value.to_string())
    }
}

/// An amount in minor units that the schema will accept.
pub fn valid_money(amount_minor: i64) -> bool {
    (1..=MAX_MONEY_MINOR).contains(&amount_minor)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u8, day: u8) -> Date {
        Date::new(y, m, day).unwrap()
    }

    #[test]
    fn dates_are_validated() {
        assert!(Date::new(2026, 2, 29).is_err());
        assert!(Date::new(2028, 2, 29).is_ok());
        assert!(Date::new(2100, 2, 29).is_err());
        assert!(Date::new(2000, 2, 29).is_ok());
        assert!(Date::new(2026, 13, 1).is_err());
        assert!(Date::new(2026, 4, 31).is_err());
        assert!(Date::new(0, 1, 1).is_err());
    }

    #[test]
    fn day_counts_match_the_calendar() {
        assert_eq!(d(1970, 1, 1).to_days(), 0);
        assert_eq!(d(2000, 3, 1).to_days(), 11_017);
        assert_eq!(d(2026, 12, 7).to_days(), 20_794);
        assert_eq!(d(2026, 1, 31).days_until(d(2026, 2, 28)), 28);
        assert_eq!(d(2028, 1, 31).days_until(d(2028, 2, 29)), 29);
        assert_eq!(d(2026, 3, 1).days_until(d(2026, 2, 1)), -28);
    }

    #[test]
    fn anchor_day_is_kept_through_short_months() {
        // Start on the 31st: Feb is clamped, then the 31st returns.
        let jan = d(2026, 1, 31);
        let feb = period_end(jan, 1, 31).unwrap();
        assert_eq!(feb, d(2026, 2, 28));
        let mar = period_end(feb, 1, 31).unwrap();
        assert_eq!(mar, d(2026, 3, 31));
        let apr = period_end(mar, 1, 31).unwrap();
        assert_eq!(apr, d(2026, 4, 30));
        assert_eq!(period_end(apr, 1, 31).unwrap(), d(2026, 5, 31));
        // Leap year.
        assert_eq!(period_end(d(2028, 1, 31), 1, 31).unwrap(), d(2028, 2, 29));
        // A normal day and several months, across a year end.
        assert_eq!(period_end(d(2026, 12, 7), 1, 7).unwrap(), d(2027, 1, 7));
        assert_eq!(period_end(d(2026, 11, 15), 3, 15).unwrap(), d(2027, 2, 15));
        assert_eq!(period_end(d(2026, 12, 7), 12, 7).unwrap(), d(2027, 12, 7));
    }

    #[test]
    fn period_end_rejects_bad_input() {
        let start = d(2026, 1, 1);
        assert_eq!(period_end(start, 0, 1), Err(BillingError::InvalidMonths));
        assert_eq!(period_end(start, 13, 1), Err(BillingError::InvalidMonths));
        assert_eq!(period_end(start, 1, 0), Err(BillingError::InvalidAnchor));
        assert_eq!(period_end(start, 1, 32), Err(BillingError::InvalidAnchor));
        assert_eq!(
            period_end(d(9999, 12, 1), 1, 1),
            Err(BillingError::InvalidDate)
        );
    }

    #[test]
    fn early_renewal_extends_and_late_renewal_restarts() {
        // Instants as plain numbers: the end is in the future.
        assert_eq!(period_start(100_i64, Some(150)), 150);
        // Expired: starts when settled.
        assert_eq!(period_start(100_i64, Some(90)), 100);
        // Ends exactly now: no gap and no overlap, starts now.
        assert_eq!(period_start(100_i64, Some(100)), 100);
        // First period.
        assert_eq!(period_start(100_i64, None), 100);
    }

    #[test]
    fn tax_modes_split_exactly() {
        let a = tax_none(100_000).unwrap();
        assert_eq!(
            (a.net_minor, a.tax_minor, a.gross_minor),
            (100_000, 0, 100_000)
        );

        // 16 % inclusive on KES 1,160.00: tax is exactly 160.00.
        let a = tax_inclusive(116_000, 1_600).unwrap();
        assert_eq!(
            (a.net_minor, a.tax_minor, a.gross_minor),
            (100_000, 16_000, 116_000)
        );
        // 16 % exclusive on KES 1,000.00.
        let a = tax_exclusive(100_000, 1_600).unwrap();
        assert_eq!(
            (a.net_minor, a.tax_minor, a.gross_minor),
            (100_000, 16_000, 116_000)
        );

        // Rounding is half up, once: 1,000.00 gross at 16 % inclusive.
        let a = tax_inclusive(100_000, 1_600).unwrap();
        assert_eq!(a.tax_minor, 13_793);
        assert_eq!(a.net_minor + a.tax_minor, a.gross_minor);
        // Half exactly rounds up: net 3 at 50 % -> 1.5 -> 2.
        assert_eq!(tax_exclusive(3, 5_000).unwrap().tax_minor, 2);
        assert_eq!(tax_exclusive(1, 5_000).unwrap().tax_minor, 1);
        // Zero rate and zero amount.
        assert_eq!(tax_inclusive(500, 0).unwrap().tax_minor, 0);
        assert_eq!(tax_exclusive(0, 1_600).unwrap().gross_minor, 0);
    }

    #[test]
    fn tax_always_balances() {
        for gross in [0_i64, 1, 7, 99, 100, 1_234, 99_999, 12_345_678] {
            for rate in [0_i64, 1, 800, 1_600, 2_500, 5_000] {
                let a = tax_inclusive(gross, rate).unwrap();
                assert_eq!(a.net_minor + a.tax_minor, a.gross_minor);
                assert!(a.tax_minor >= 0 && a.net_minor >= 0);
                let b = tax_exclusive(gross, rate).unwrap();
                assert_eq!(b.net_minor + b.tax_minor, b.gross_minor);
            }
        }
    }

    #[test]
    fn tax_rejects_bad_input() {
        assert_eq!(tax_inclusive(-1, 1_600), Err(BillingError::InvalidAmount));
        assert_eq!(tax_exclusive(100, -1), Err(BillingError::InvalidRate));
        assert_eq!(tax_exclusive(100, 5_001), Err(BillingError::InvalidRate));
        assert_eq!(tax_none(-5), Err(BillingError::InvalidAmount));
        assert_eq!(tax_exclusive(i64::MAX, 5_000), Err(BillingError::Overflow));
    }

    #[test]
    fn refund_is_prorated_and_rounded_down() {
        // KES 1,000.00, 30-day period, 10 whole days left: 333.33 down.
        let r = prorate_refund(100_000, 0, 0, 10, 30).unwrap();
        assert_eq!(r.credit_minor, 33_333);
        assert_eq!((r.tax_part_minor, r.net_part_minor), (0, 33_333));
        // Unstarted period: everything.
        let r = prorate_refund(100_000, 0, 0, 30, 30).unwrap();
        assert_eq!(r.credit_minor, 100_000);
        // Nothing left.
        assert_eq!(
            prorate_refund(100_000, 0, 0, 0, 30).unwrap().credit_minor,
            0
        );
    }

    #[test]
    fn refund_splits_tax_and_never_exceeds_the_remainder() {
        // 116,000 gross with 16,000 tax, half the period left.
        let r = prorate_refund(116_000, 16_000, 0, 15, 30).unwrap();
        assert_eq!(r.credit_minor, 58_000);
        assert_eq!(r.tax_part_minor, 8_000);
        assert_eq!(r.net_part_minor, 50_000);
        assert_eq!(r.tax_part_minor + r.net_part_minor, r.credit_minor);
        // Part already refunded: capped at what is left.
        let r = prorate_refund(116_000, 16_000, 100_000, 30, 30).unwrap();
        assert_eq!(r.credit_minor, 16_000);
        // Everything already refunded.
        assert_eq!(
            prorate_refund(116_000, 16_000, 116_000, 30, 30)
                .unwrap()
                .credit_minor,
            0
        );
    }

    #[test]
    fn refund_rejects_bad_input() {
        assert_eq!(
            prorate_refund(100, 0, 0, 1, 0),
            Err(BillingError::InvalidDays)
        );
        assert_eq!(
            prorate_refund(100, 0, 0, 31, 30),
            Err(BillingError::InvalidDays)
        );
        assert_eq!(
            prorate_refund(100, 0, 0, -1, 30),
            Err(BillingError::InvalidDays)
        );
        assert_eq!(
            prorate_refund(100, 200, 0, 1, 30),
            Err(BillingError::InvalidAmount)
        );
        assert_eq!(
            prorate_refund(100, 0, 101, 1, 30),
            Err(BillingError::InvalidAmount)
        );
        // Huge amounts do not overflow the intermediate product.
        assert!(prorate_refund(i64::MAX, 0, 0, 30, 31).is_ok());
    }

    #[test]
    fn settlement_is_oldest_first_and_all_or_nothing() {
        // Exact payment settles one invoice.
        assert_eq!(plan_settlements(1_000, &[1_000, 1_000]).unwrap(), (1, 0));
        // Partial: nothing settles, balance kept.
        assert_eq!(plan_settlements(400, &[1_000]).unwrap(), (0, 400));
        // Overpay settles two and leaves the change.
        assert_eq!(
            plan_settlements(2_500, &[1_000, 1_000, 1_000]).unwrap(),
            (2, 500)
        );
        // A cheaper later invoice does not jump the queue.
        assert_eq!(plan_settlements(500, &[1_000, 400]).unwrap(), (0, 500));
        // No invoices.
        assert_eq!(plan_settlements(500, &[]).unwrap(), (0, 500));
        assert_eq!(plan_settlements(-1, &[]), Err(BillingError::InvalidAmount));
    }

    #[test]
    fn reversal_unwinds_only_as_much_as_needed() {
        // Money is still in the wallet: nothing to unwind.
        assert_eq!(plan_reversal(1_000, 1_000, &[]), Ok(0));
        assert_eq!(plan_reversal(1_500, 1_000, &[900]), Ok(0));
        // Payment of 1,000 paid one later settlement of 1,000.
        assert_eq!(plan_reversal(0, 1_000, &[1_000]), Ok(1));
        // Payment settled several invoices; newest first until covered.
        assert_eq!(plan_reversal(0, 2_500, &[1_000, 1_000, 1_000]), Ok(3));
        assert_eq!(plan_reversal(600, 2_500, &[1_000, 1_000, 1_000]), Ok(2));
        // A refunded settlement only returns what was left of it.
        assert_eq!(plan_reversal(0, 1_000, &[400, 600]), Ok(2));
        // Money spent by an adjustment: refuse and say how much is missing.
        assert_eq!(
            plan_reversal(0, 1_000, &[400]),
            Err(BillingError::Shortfall(600))
        );
        assert_eq!(
            plan_reversal(0, 1_000, &[]),
            Err(BillingError::Shortfall(1_000))
        );
    }

    #[test]
    fn payment_accounts_references_and_amounts() {
        assert_eq!(payment_asset_code("cash"), Some("1010"));
        assert_eq!(payment_asset_code("other"), Some("1010"));
        assert_eq!(payment_asset_code("mpesa"), Some("1020"));
        assert_eq!(payment_asset_code("bank"), Some("1030"));
        assert_eq!(payment_asset_code("card"), None);
        assert!(payment_needs_reference("mpesa") && payment_needs_reference("bank"));
        assert!(!payment_needs_reference("cash"));
        assert_eq!(clean_reference("  SGH7K2  ").as_deref(), Some("SGH7K2"));
        assert_eq!(clean_reference("   "), None);
        assert_eq!(clean_reference("a\nb"), None);
        assert_eq!(clean_reference(&"x".repeat(101)), None);
        assert!(valid_money(1) && valid_money(MAX_MONEY_MINOR));
        assert!(!valid_money(0) && !valid_money(-5) && !valid_money(MAX_MONEY_MINOR + 1));
    }
}
