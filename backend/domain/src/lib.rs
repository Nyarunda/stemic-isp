//! Domain-only primitives; no persistence or financial posting is implemented here.
#![forbid(unsafe_code)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Debit,
    Credit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JournalLine {
    pub side: Side,
    /// Positive amount in the minor units of the entry's single currency.
    pub minor_units: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JournalError {
    TooFewLines,
    NonPositiveAmount,
    Unbalanced,
}

/// A preliminary domain check. Database-side atomic posting and immutability
/// must also be enforced before accepting real payments.
pub fn validate_journal(lines: &[JournalLine]) -> Result<(), JournalError> {
    if lines.len() < 2 {
        return Err(JournalError::TooFewLines);
    }
    let (mut debit, mut credit) = (0_i128, 0_i128);
    for line in lines {
        if line.minor_units <= 0 {
            return Err(JournalError::NonPositiveAmount);
        }
        match line.side {
            Side::Debit => debit += i128::from(line.minor_units),
            Side::Credit => credit += i128::from(line.minor_units),
        }
    }
    if debit == 0 || debit != credit {
        return Err(JournalError::Unbalanced);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn debit(minor_units: i64) -> JournalLine {
        JournalLine {
            side: Side::Debit,
            minor_units,
        }
    }
    fn credit(minor_units: i64) -> JournalLine {
        JournalLine {
            side: Side::Credit,
            minor_units,
        }
    }

    #[test]
    fn accepts_two_balanced_lines() {
        assert_eq!(validate_journal(&[debit(5000), credit(5000)]), Ok(()));
    }
    #[test]
    fn accepts_split_credit() {
        assert_eq!(
            validate_journal(&[debit(5000), credit(4000), credit(1000)]),
            Ok(())
        );
    }
    #[test]
    fn rejects_unbalanced() {
        assert_eq!(
            validate_journal(&[debit(5000), credit(4999)]),
            Err(JournalError::Unbalanced)
        );
    }
    #[test]
    fn rejects_single_line() {
        assert_eq!(
            validate_journal(&[debit(1)]),
            Err(JournalError::TooFewLines)
        );
    }
    #[test]
    fn rejects_zero_and_negative() {
        assert_eq!(
            validate_journal(&[debit(0), credit(0)]),
            Err(JournalError::NonPositiveAmount)
        );
        assert_eq!(
            validate_journal(&[debit(-1), credit(-1)]),
            Err(JournalError::NonPositiveAmount)
        );
    }
    #[test]
    fn large_valid_totals_do_not_overflow_i64() {
        assert_eq!(
            validate_journal(&[debit(i64::MAX), debit(1), credit(i64::MAX), credit(1)]),
            Ok(())
        );
    }
}
