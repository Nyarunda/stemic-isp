//! Domain-only primitives: journal validation and the permission catalogue.
//! No I/O lives here, so everything is unit-testable without a database.
#![forbid(unsafe_code)]

pub mod billing;
pub mod gateway;
pub mod mock_activation_gate;
pub mod provisioning;
pub mod wireguard;

/// Every permission the platform checks. Must match `isp.permissions`
/// (migration 0003); a test in the API crate compares the two.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Permission {
    TenantRead,
    TenantManage,
    UsersRead,
    UsersManage,
    RolesRead,
    AuditRead,
    JournalRead,
    JournalPost,
    JournalReverse,
    AccountsManage,
    SecretsManage,
    RoutersRead,
    RoutersManage,
    RoutersCredentials,
    RoutersWrites,
    CustomersRead,
    CustomersManage,
    PlansRead,
    PlansManage,
    BillingRead,
    PaymentsRecord,
    PaymentsReverse,
    WalletAdjust,
    PaymentsRefund,
    VouchersRead,
    VouchersManage,
    VouchersVoid,
    VouchersVoidApprove,
    PaymentsVerify,
    TicketsRead,
    TicketsManage,
    TicketsAssign,
    TicketsInternal,
    TicketsSettings,
    InventoryRead,
    InventoryManage,
}

impl Permission {
    pub const ALL: [Permission; 36] = [
        Permission::TenantRead,
        Permission::TenantManage,
        Permission::UsersRead,
        Permission::UsersManage,
        Permission::RolesRead,
        Permission::AuditRead,
        Permission::JournalRead,
        Permission::JournalPost,
        Permission::JournalReverse,
        Permission::AccountsManage,
        Permission::SecretsManage,
        Permission::RoutersRead,
        Permission::RoutersManage,
        Permission::RoutersCredentials,
        Permission::RoutersWrites,
        Permission::CustomersRead,
        Permission::CustomersManage,
        Permission::PlansRead,
        Permission::PlansManage,
        Permission::BillingRead,
        Permission::PaymentsRecord,
        Permission::PaymentsReverse,
        Permission::WalletAdjust,
        Permission::PaymentsRefund,
        Permission::VouchersRead,
        Permission::VouchersManage,
        Permission::VouchersVoid,
        Permission::VouchersVoidApprove,
        Permission::PaymentsVerify,
        Permission::TicketsRead,
        Permission::TicketsManage,
        Permission::TicketsAssign,
        Permission::TicketsInternal,
        Permission::TicketsSettings,
        Permission::InventoryRead,
        Permission::InventoryManage,
    ];

    pub const fn key(self) -> &'static str {
        match self {
            Permission::TenantRead => "tenant.read",
            Permission::TenantManage => "tenant.manage",
            Permission::UsersRead => "users.read",
            Permission::UsersManage => "users.manage",
            Permission::RolesRead => "roles.read",
            Permission::AuditRead => "audit.read",
            Permission::JournalRead => "journal.read",
            Permission::JournalPost => "journal.post",
            Permission::JournalReverse => "journal.reverse",
            Permission::AccountsManage => "accounts.manage",
            Permission::SecretsManage => "secrets.manage",
            Permission::RoutersRead => "routers.read",
            Permission::RoutersManage => "routers.manage",
            Permission::RoutersCredentials => "routers.credentials",
            Permission::RoutersWrites => "routers.writes",
            Permission::CustomersRead => "customers.read",
            Permission::CustomersManage => "customers.manage",
            Permission::PlansRead => "plans.read",
            Permission::PlansManage => "plans.manage",
            Permission::BillingRead => "billing.read",
            Permission::PaymentsRecord => "payments.record",
            Permission::PaymentsReverse => "payments.reverse",
            Permission::WalletAdjust => "wallet.adjust",
            Permission::PaymentsRefund => "payments.refund",
            Permission::VouchersRead => "vouchers.read",
            Permission::VouchersManage => "vouchers.manage",
            Permission::VouchersVoid => "vouchers.void",
            Permission::VouchersVoidApprove => "vouchers.void_approve",
            Permission::PaymentsVerify => "payments.verify",
            Permission::TicketsRead => "tickets.read",
            Permission::TicketsManage => "tickets.manage",
            Permission::TicketsAssign => "tickets.assign",
            Permission::TicketsInternal => "tickets.internal",
            Permission::TicketsSettings => "tickets.settings",
            Permission::InventoryRead => "inventory.read",
            Permission::InventoryManage => "inventory.manage",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    const fn bit(self) -> u64 {
        1u64 << (self as u32)
    }
}

/// A compact set of permissions (one bit each): no allocation per request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PermissionSet(u64);

impl PermissionSet {
    pub fn insert(&mut self, permission: Permission) {
        self.0 |= permission.bit();
    }

    pub fn contains(self, permission: Permission) -> bool {
        self.0 & permission.bit() != 0
    }

    pub fn iter(self) -> impl Iterator<Item = Permission> {
        Permission::ALL
            .into_iter()
            .filter(move |p| self.contains(*p))
    }
}

impl FromIterator<Permission> for PermissionSet {
    fn from_iter<I: IntoIterator<Item = Permission>>(iter: I) -> Self {
        let mut set = PermissionSet::default();
        for permission in iter {
            set.insert(permission);
        }
        set
    }
}

/// A role may only be granted by someone whose own role ranks at least as high,
/// and nobody may change their own role (privilege escalation guard).
pub fn may_assign_role(
    actor_rank: i32,
    target_current_rank: Option<i32>,
    new_rank: i32,
    is_self: bool,
) -> bool {
    !is_self
        && new_rank <= actor_rank
        && target_current_rank.is_none_or(|current| current <= actor_rank)
}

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
    fn permission_keys_round_trip_and_are_unique() {
        let mut keys: Vec<&str> = Permission::ALL.iter().map(|p| p.key()).collect();
        for p in Permission::ALL {
            assert_eq!(Permission::from_key(p.key()), Some(p));
        }
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), Permission::ALL.len());
        assert_eq!(Permission::from_key("nope.nope"), None);
    }

    #[test]
    fn permission_bits_are_distinct_and_all_permissions_fit() {
        assert!(Permission::ALL.len() < 64);
        let mut bits = std::collections::HashSet::new();
        for permission in Permission::ALL {
            assert!(bits.insert(permission.bit()));
        }
        let set: PermissionSet = Permission::ALL.into_iter().collect();
        assert_eq!(set.iter().count(), Permission::ALL.len());
        for permission in Permission::ALL {
            assert!(set.contains(permission));
        }
    }

    #[test]
    fn permission_set_membership() {
        let set: PermissionSet = [Permission::UsersRead, Permission::JournalPost]
            .into_iter()
            .collect();
        assert!(set.contains(Permission::UsersRead));
        assert!(!set.contains(Permission::UsersManage));
        assert_eq!(set.iter().count(), 2);
    }

    #[test]
    fn role_assignment_blocks_escalation() {
        // admin (80) may grant support (40)
        assert!(may_assign_role(80, Some(10), 40, false));
        // admin may not grant owner (100)
        assert!(!may_assign_role(80, None, 100, false));
        // admin may not change an owner's role
        assert!(!may_assign_role(80, Some(100), 40, false));
        // nobody changes their own role
        assert!(!may_assign_role(100, Some(100), 100, true));
        // owner may grant owner
        assert!(may_assign_role(100, None, 100, false));
    }

    #[test]
    fn large_valid_totals_do_not_overflow_i64() {
        assert_eq!(
            validate_journal(&[debit(i64::MAX), debit(1), credit(i64::MAX), credit(1)]),
            Ok(())
        );
    }
}
