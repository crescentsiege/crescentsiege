#![allow(clippy::expect_used, clippy::panic)]

use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use cs_storage::{
    AccountId, AccountNameRule, AccountRuleError, AccountRules, CharId, CharacterRetentionConfig,
    CharacterState, DEFAULT_ITERATIONS, DEFAULT_MAX_KV_VALUE_BYTES, DEFAULT_MAX_PENDING_RETRIES,
    DEFAULT_MEMORY_KIB, DEFAULT_OUTPUT_LEN, DEFAULT_PARALLELISM, DEFAULT_SALT_LEN, EncodedPasswordHash,
    EnqueueError, GmLevel, LATEST_SCHEMA_VERSION, MIGRATIONS, ManualClock, PasswordHashConfig,
    PasswordHashParams, PasswordHasher, PasswordRule, PasswordVerifyOutcome, ReplyError, SECS_PER_DAY,
    SqliteStorage, StatValue, Storage, StorageConfig, StorageError, StorageLimits, StorageTaskConfig,
    fold_name, names_match, password, spawn_storage_task,
};
use rusqlite::Connection;

#[path = "support/storage_common.rs"]
#[allow(dead_code)]
mod common;
use common::{FaultyStorage, fast_hash, fast_hash_config, item_slot, sample_character, test_dir};

/// A direct SQLite connection for setting up or inspecting a test database. Its writes skip
/// fsync (`synchronous = OFF`): the setup needs no durability, and per-statement syncs made
/// building an old schema take seconds. The storage under test keeps its own WAL settings.
fn raw_open(path: impl AsRef<std::path::Path>) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "synchronous", "OFF")?;
    Ok(conn)
}

/// T-ACC-01 (ACC-001, ACC-002, ACC-003, ARCH-092):
/// Account name and password rules (default and configured); Argon2id default params (64 MiB,
/// 3 passes, parallelism 1, 16-byte salt, 32-byte output); pure off-thread hashing/verification/dummy
/// verification; upgrade of older hash parameters via compare-and-set.
#[test]
fn t_acc_01_rules_hashing_and_parameter_upgrade() {
    // 1. Default ACC-001 rules: 3..=20 chars from [A-Za-z0-9_], passwords 8..=128 bytes any chars.
    let default_rules = AccountRules::default();
    assert!(matches!(
        default_rules.validate_name("ab"),
        Err(AccountRuleError::NameLength {
            actual: 2,
            min: 3,
            max: 20
        })
    ));
    assert!(default_rules.validate_name("abc").is_ok());
    assert!(default_rules.validate_name("Abc_0123456789_XYZ_1").is_ok());
    assert!(matches!(
        default_rules.validate_name("Abc_0123456789_XYZ_12"),
        Err(AccountRuleError::NameLength { actual: 21, .. })
    ));
    assert_eq!(
        default_rules.validate_name("bad-name"),
        Err(AccountRuleError::NameDisallowedChar)
    );
    assert_eq!(
        default_rules.validate_name("bad name"),
        Err(AccountRuleError::NameDisallowedChar)
    );
    assert_eq!(
        default_rules.validate_name("üser"),
        Err(AccountRuleError::NameDisallowedChar)
    );

    assert!(matches!(
        default_rules.validate_password("1234567"),
        Err(AccountRuleError::PasswordLength {
            actual: 7,
            min: 8,
            max: 128
        })
    ));
    assert!(default_rules.validate_password("12345678").is_ok());
    assert!(default_rules.validate_password("p@ss word! 日本語").is_ok());
    assert!(default_rules.validate_password(&"x".repeat(128)).is_ok());
    assert!(matches!(
        default_rules.validate_password(&"x".repeat(129)),
        Err(AccountRuleError::PasswordLength { actual: 129, .. })
    ));
    assert!(matches!(
        default_rules.validate_password(&"🔥".repeat(33)),
        Err(AccountRuleError::PasswordLength { actual: 132, .. })
    ));

    // 2. Configured rules (custom lengths, allowed chars, required password classes).
    let custom_rules = AccountRules {
        name: AccountNameRule {
            min_chars: 4,
            max_chars: 12,
            allow_ascii_letters: true,
            allow_ascii_digits: true,
            extra_allowed: "-.".to_owned(),
        },
        password: PasswordRule {
            min_bytes: 10,
            max_bytes: 32,
            require_uppercase: true,
            require_lowercase: true,
            require_digit: true,
            require_symbol: true,
        },
    };
    assert!(custom_rules.validate_name("hero.1-a").is_ok());
    assert_eq!(
        custom_rules.validate_name("hero_1"),
        Err(AccountRuleError::NameDisallowedChar)
    );
    assert!(matches!(
        custom_rules.validate_name("abc"),
        Err(AccountRuleError::NameLength { actual: 3, .. })
    ));
    assert_eq!(
        custom_rules.validate_password("alllowercase1!"),
        Err(AccountRuleError::PasswordMissingClass {
            requirement: "uppercase"
        })
    );
    assert_eq!(
        custom_rules.validate_password("ALLUPPERCASE1!"),
        Err(AccountRuleError::PasswordMissingClass {
            requirement: "lowercase"
        })
    );
    assert_eq!(
        custom_rules.validate_password("NoDigitsHere!"),
        Err(AccountRuleError::PasswordMissingClass { requirement: "digit" })
    );
    assert_eq!(
        custom_rules.validate_password("NoSymbols123"),
        Err(AccountRuleError::PasswordMissingClass {
            requirement: "symbol"
        })
    );
    assert!(custom_rules.validate_password("ValidPass1!").is_ok());

    // 3. Default Argon2id parameters match ACC-002 (64 MiB, 3 passes, parallelism 1, 16-byte salt, 32-byte output).
    let default_cfg = PasswordHashConfig::default();
    assert_eq!(default_cfg.memory_kib, DEFAULT_MEMORY_KIB);
    assert_eq!(default_cfg.memory_kib, 65_536);
    assert_eq!(default_cfg.iterations, DEFAULT_ITERATIONS);
    assert_eq!(default_cfg.iterations, 3);
    assert_eq!(default_cfg.parallelism, DEFAULT_PARALLELISM);
    assert_eq!(default_cfg.parallelism, 1);
    assert_eq!(default_cfg.salt_len, DEFAULT_SALT_LEN);
    assert_eq!(default_cfg.salt_len, 16);
    assert_eq!(default_cfg.output_len, DEFAULT_OUTPUT_LEN);
    assert_eq!(default_cfg.output_len, 32);

    // A hash, and two verifications, at these full-cost defaults are in `storage_heavy`
    // (`acc_002_default_argon2id_hash_verifies_and_needs_no_rehash`).

    // verify_dummy executes full Argon2id work with the same params for unknown accounts (Defect 1 & 3).
    password::verify_dummy("any-password", &fast_hash_config()).expect("dummy ok");
    assert!(
        password::verify_dummy(
            "any-password",
            &PasswordHashConfig {
                memory_kib: 0,
                ..fast_hash_config()
            }
        )
        .is_err()
    );

    // 4. End-to-end storage + off-thread pool upgrade flow (Defect 1 & 4).
    let dir = test_dir();
    let db_path = dir.path().join("acc01.sqlite");
    let clock = Arc::new(ManualClock::new(1_700_000_000));

    let old_params = PasswordHashConfig {
        memory_kib: 1024,
        iterations: 1,
        parallelism: 1,
        salt_len: 16,
        output_len: 32,
    };
    let new_params = PasswordHashConfig {
        memory_kib: 4096,
        iterations: 2,
        parallelism: 1,
        salt_len: 16,
        output_len: 32,
    };

    let storage = SqliteStorage::open(
        &db_path,
        StorageConfig {
            account_rules: custom_rules,
            ..StorageConfig::default()
        },
        clock,
    )
    .expect("open");

    let old_hash = password::hash("ValidPass1!", &old_params).expect("old hash");
    assert!(matches!(
        storage.create_account("bad_name", &old_hash),
        Err(StorageError::AccountRule(AccountRuleError::NameDisallowedChar))
    ));

    let acc = storage
        .create_account("Alice.1", &old_hash)
        .expect("create account");

    // Fetch stored hash from storage, verify off-thread with stronger params.
    let fetched = storage
        .get_account_with_hash_by_name("ALICE.1")
        .expect("lookup")
        .expect("exists");
    assert_eq!(fetched.account.id, acc.id);
    assert_eq!(fetched.account.name, "Alice.1");
    assert!(!password::verify("WrongPass1!", &fetched.password_hash).expect("verify wrong"));
    assert!(password::verify("ValidPass1!", &fetched.password_hash).expect("verify ok"));
    assert!(password::needs_rehash(&fetched.password_hash, &new_params).expect("needs rehash"));

    // Upgrade via compare_and_set_password_hash.
    let new_hash = password::hash("ValidPass1!", &new_params).expect("new hash");
    assert!(
        storage
            .compare_and_set_password_hash(acc.id, &fetched.password_hash, &new_hash)
            .expect("cas upgrade")
    );

    let after = storage
        .get_account_password_hash(acc.id)
        .expect("get hash")
        .expect("present");
    let after_params = after.params().expect("params");
    assert_eq!(after_params.memory_kib, 4096);
    assert_eq!(after_params.iterations, 2);
    assert!(!password::needs_rehash(&after, &new_params).expect("no longer needs rehash"));
}

/// Defect 8: `params_need_upgrade` compares output_len and never downgrades stronger parameters.
#[test]
fn params_need_upgrade_checks_output_len_and_never_downgrades() {
    let base_cfg = PasswordHashConfig {
        memory_kib: 4096,
        iterations: 2,
        parallelism: 2,
        salt_len: 16,
        output_len: 32,
    };
    let stored_hash = password::hash("testpassword123", &base_cfg).expect("hash");
    let stored_params = stored_hash.params().expect("params");

    // Identical config -> no upgrade.
    assert!(!password::params_need_upgrade(&stored_params, &base_cfg));
    assert!(!password::needs_rehash(&stored_hash, &base_cfg).expect("needs_rehash"));

    // Stronger in each individual dimension -> upgrade!
    assert!(password::params_need_upgrade(
        &stored_params,
        &PasswordHashConfig {
            memory_kib: 8192,
            ..base_cfg
        }
    ));
    assert!(password::params_need_upgrade(
        &stored_params,
        &PasswordHashConfig {
            iterations: 3,
            ..base_cfg
        }
    ));
    assert!(password::params_need_upgrade(
        &stored_params,
        &PasswordHashConfig {
            parallelism: 4,
            ..base_cfg
        }
    ));
    assert!(password::params_need_upgrade(
        &stored_params,
        &PasswordHashConfig {
            output_len: 64,
            ..base_cfg
        }
    ));
    assert!(password::params_need_upgrade(
        &stored_params,
        &PasswordHashConfig {
            salt_len: 24,
            ..base_cfg
        }
    ));

    // Weaker in ANY dimension -> NEVER downgrade, even if another dimension is stronger!
    assert!(!password::params_need_upgrade(
        &stored_params,
        &PasswordHashConfig {
            memory_kib: 2048,
            iterations: 10,
            ..base_cfg
        }
    ));
    assert!(!password::params_need_upgrade(
        &stored_params,
        &PasswordHashConfig {
            memory_kib: 16384,
            iterations: 1,
            ..base_cfg
        }
    ));
    assert!(!password::params_need_upgrade(
        &stored_params,
        &PasswordHashConfig {
            memory_kib: 16384,
            parallelism: 1,
            ..base_cfg
        }
    ));
    assert!(!password::params_need_upgrade(
        &stored_params,
        &PasswordHashConfig {
            memory_kib: 16384,
            output_len: 16,
            ..base_cfg
        }
    ));
    assert!(!password::params_need_upgrade(
        &stored_params,
        &PasswordHashConfig {
            memory_kib: 16384,
            salt_len: 12,
            ..base_cfg
        }
    ));

    // Algorithm upgrade (e.g. legacy argon2i -> argon2id) when costs are >= stored.
    let legacy_params = PasswordHashParams {
        algorithm: "argon2i".to_owned(),
        ..stored_params
    };
    assert!(password::params_need_upgrade(&legacy_params, &base_cfg));
    // Still does not downgrade if configured memory is weaker than legacy hash.
    assert!(!password::params_need_upgrade(
        &legacy_params,
        &PasswordHashConfig {
            memory_kib: 1024,
            ..base_cfg
        }
    ));

    // Verify PasswordHasher::verify_password honours output_len upgrade.
    let out64_hasher = PasswordHasher::new(PasswordHashConfig {
        output_len: 64,
        ..base_cfg
    });
    assert_eq!(
        out64_hasher
            .verify_password("testpassword123", stored_hash.as_phc())
            .expect("verify"),
        PasswordVerifyOutcome::Valid { needs_upgrade: true }
    );
    let weaker_out_hasher = PasswordHasher::new(PasswordHashConfig {
        output_len: 16,
        ..base_cfg
    });
    assert_eq!(
        weaker_out_hasher
            .verify_password("testpassword123", stored_hash.as_phc())
            .expect("verify"),
        PasswordVerifyOutcome::Valid { needs_upgrade: false }
    );
}

/// Defect 4: `compare_and_set_password_hash` never overwrites a newer password and reports
/// `Ok(false)` (not an error) when 0 rows match.
#[test]
fn compare_and_set_password_hash_prevents_stale_overwrite() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let storage = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");

    let hash_v1 = fast_hash("old_password_1");
    let hash_v1_upgraded = fast_hash("old_password_1");
    let hash_v2 = fast_hash("brand_new_password_2");
    let hash_v2_upgraded = fast_hash("brand_new_password_2");

    let acc = storage.create_account("CasUser", &hash_v1).expect("create");

    // Concurrent password change happens before login rehash finishes.
    storage
        .set_password_hash(acc.id, &hash_v2)
        .expect("concurrent set_password_hash");

    // Stale CAS using hash_v1 must NOT overwrite hash_v2 and must return Ok(false).
    let swapped = storage
        .compare_and_set_password_hash(acc.id, &hash_v1, &hash_v1_upgraded)
        .expect("stale cas must not error");
    assert!(!swapped);
    assert_eq!(
        storage
            .get_account_password_hash(acc.id)
            .expect("get hash")
            .expect("present"),
        hash_v2
    );

    // Matching CAS using hash_v2 succeeds and updates the stored hash.
    let swapped2 = storage
        .compare_and_set_password_hash(acc.id, &hash_v2, &hash_v2_upgraded)
        .expect("matching cas");
    assert!(swapped2);
    assert_eq!(
        storage
            .get_account_password_hash(acc.id)
            .expect("get hash")
            .expect("present"),
        hash_v2_upgraded
    );

    // Missing account ID also returns Ok(false) (0 rows updated is not an error).
    assert!(
        !storage
            .compare_and_set_password_hash(AccountId(999_999), &hash_v2, &hash_v2_upgraded)
            .expect("missing account cas")
    );
}

/// Nit 4: login lookup validates ACC-001 before folding so non-ASCII spellings such as
/// U+212A KELVIN SIGN never match an ASCII account.
#[test]
fn login_lookup_rejects_non_ascii_kelvin_sign_before_folding() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let storage = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");

    let acc = storage
        .create_account("kestrel", &fast_hash("password123"))
        .expect("create kestrel");

    // Confirm U+212A KELVIN SIGN genuinely folds to ASCII 'k' under Unicode case folding.
    let kelvin_spelling = "\u{212A}estrel";
    assert_eq!(fold_name(kelvin_spelling), "kestrel");

    // Normal ASCII case-insensitive lookup succeeds.
    assert_eq!(
        storage
            .get_account_by_name("KESTREL")
            .expect("ascii lookup")
            .expect("found")
            .id,
        acc.id
    );
    assert_eq!(
        storage
            .get_account_with_hash_by_name("Kestrel")
            .expect("ascii auth lookup")
            .expect("found")
            .account
            .id,
        acc.id
    );

    // Kelvin sign spelling fails ACC-001 validation before folding -> must return Ok(None).
    assert!(
        storage
            .get_account_by_name(kelvin_spelling)
            .expect("kelvin lookup")
            .is_none()
    );
    assert!(
        storage
            .get_account_with_hash_by_name(kelvin_spelling)
            .expect("kelvin auth lookup")
            .is_none()
    );
}

/// Account CRUD, bans (ACC-006), GM levels (ACC-007), set_password_hash and last_login.
#[test]
fn accounts_crud_bans_gm_and_last_login() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let storage = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).expect("open");

    let pw1 = fast_hash("password123");
    let a1 = storage.create_account("Warden_01", &pw1).expect("create a1");
    assert_eq!(a1.name, "Warden_01");
    assert_eq!(a1.gm_level, GmLevel::Player);
    assert!(a1.ban.is_none());
    assert_eq!(a1.created_at, 1_700_000_000);
    assert_eq!(a1.last_login_at, None);

    // Case-insensitive uniqueness.
    assert_eq!(
        storage.create_account("warden_01", &fast_hash("anotherpass")),
        Err(StorageError::AccountNameTaken)
    );

    let fetched = storage
        .get_account_by_name("WARDEN_01")
        .expect("lookup")
        .expect("exists");
    assert_eq!(fetched.id, a1.id);
    assert_eq!(fetched.name, "Warden_01");

    // Set password hash.
    let pw2 = fast_hash("newpassword99");
    storage.set_password_hash(a1.id, &pw2).expect("set password hash");
    let stored = storage
        .get_account_password_hash(a1.id)
        .expect("get hash")
        .expect("present");
    assert!(!password::verify("password123", &stored).expect("old pw"));
    assert!(password::verify("newpassword99", &stored).expect("new pw"));

    // GM levels 0..=3 (ACC-007).
    assert_eq!(GmLevel::try_from(4), Err(StorageError::InvalidGmLevel(4)));
    for level in [
        GmLevel::Helper,
        GmLevel::GameMaster,
        GmLevel::Administrator,
        GmLevel::Player,
    ] {
        storage.set_gm_level(a1.id, level).expect("set gm");
        let acc = storage.get_account_by_id(a1.id).expect("get").expect("some");
        assert_eq!(acc.gm_level, level);
    }

    // Permanent ban without reason, then timed ban with reason, then unban (ACC-006).
    storage.ban_account(a1.id, None, None).expect("perm ban");
    let perm = storage.get_account_by_id(a1.id).expect("get").expect("some");
    assert!(perm.is_banned_at(1_700_000_000));
    assert!(perm.is_banned_at(i64::MAX - 1));
    assert_eq!(perm.ban.as_ref().expect("ban").until, None);
    assert_eq!(perm.ban.as_ref().expect("ban").reason, None);

    let ban_end = 1_700_003_600;
    storage
        .ban_account(a1.id, Some(ban_end), Some("botting"))
        .expect("timed ban");
    let timed = storage.get_account_by_id(a1.id).expect("get").expect("some");
    assert!(timed.is_banned_at(ban_end - 1));
    assert!(!timed.is_banned_at(ban_end));
    assert_eq!(
        timed.ban.as_ref().expect("ban").reason.as_deref(),
        Some("botting")
    );

    storage.unban_account(a1.id).expect("unban");
    let unbanned = storage.get_account_by_id(a1.id).expect("get").expect("some");
    assert!(!unbanned.is_banned_at(1_700_000_000));
    assert!(unbanned.ban.is_none());

    // Record last login.
    clock.advance_secs(500);
    assert_eq!(unbanned.last_login_ip, None);
    let address: std::net::IpAddr = "2001:db8::7".parse().expect("address");
    let ts = storage.record_last_login(a1.id, address).expect("record login");
    assert_eq!(ts, 1_700_000_500);
    let after_login = storage.get_account_by_id(a1.id).expect("get").expect("some");
    assert_eq!(after_login.last_login_at, Some(1_700_000_500));
    assert_eq!(after_login.last_login_ip, Some(address));

    // List accounts ordered by ID.
    let a2 = storage
        .create_account("SecondUser", &fast_hash("password123"))
        .expect("create a2");
    let listed = storage.list_accounts().expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, a1.id);
    assert_eq!(listed[1].id, a2.id);
}

/// T-CHA-02, storage half (CHA-003, CHA-004, SES-011 to SES-013, Defect 6):
/// Unicode case-folding collisions (German ß/SS, Greek Σ/σ/ς, Turkish İ/i̇ and Ş/ş),
/// held names with injectable clock, own-character hold exemption on restore and rename-back,
/// soft delete, restore within purge_days, and gone after purge.
#[test]
fn t_cha_02_case_folding_name_holds_and_soft_delete_purge() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let config = StorageConfig {
        retention: CharacterRetentionConfig {
            name_hold_days: 7,
            purge_days: 30,
        },
        ..StorageConfig::default()
    };
    let storage = SqliteStorage::open_in_memory(config, clock.clone()).expect("open");

    let acc1 = storage
        .create_account("PlayerOne", &fast_hash("password123"))
        .expect("acc1");
    let acc2 = storage
        .create_account("PlayerTwo", &fast_hash("password123"))
        .expect("acc2");

    // Verify Unicode case folding pairs directly.
    assert!(names_match("STRASSE", "straße"));
    assert!(names_match("ΟΔΟΣ", "οδος"));
    assert!(names_match("ΟΔΟΣ", "ΟΔΟς"));
    assert!(names_match("ΜΈΓΑΣ", "μέγας"));
    assert!(names_match("İSTANBUL", "i\u{0307}stanbul"));
    assert!(names_match("ŞİĞÜÖÇ", "şi\u{0307}ğüöç"));
    assert!(names_match("Café", "Cafe\u{0301}"));
    assert_eq!(fold_name("STRASSE"), "strasse");
    assert_eq!(fold_name("straße"), "strasse");

    // 1. German ß vs SS collision in world 1.
    let c_german = storage
        .create_character(&sample_character(acc1.id, 1, 0, "straße"))
        .expect("create straße");
    assert_eq!(c_german.name, "straße");
    assert_eq!(
        storage.create_character(&sample_character(acc2.id, 1, 0, "STRASSE")),
        Err(StorageError::CharacterNameTaken { world: 1 })
    );
    // Allowed in a different world (world 2).
    let c_world2 = storage
        .create_character(&sample_character(acc2.id, 2, 0, "STRASSE"))
        .expect("same name in world 2");
    assert_eq!(c_world2.world, 2);

    // 2. Greek case pair (capital sigma Σ, medial σ, final ς) collision.
    storage
        .create_character(&sample_character(acc1.id, 1, 1, "ΟΔΟΣ"))
        .expect("create ΟΔΟΣ");
    assert_eq!(
        storage.create_character(&sample_character(acc2.id, 1, 0, "οδος")),
        Err(StorageError::CharacterNameTaken { world: 1 })
    );
    assert_eq!(
        storage.create_character(&sample_character(acc2.id, 1, 0, "ΟΔΟς")),
        Err(StorageError::CharacterNameTaken { world: 1 })
    );

    // 3. Turkish case pair (İ / i̇ and Ş / ş / Ğ / ğ) collision.
    storage
        .create_character(&sample_character(acc1.id, 1, 2, "ŞİĞÜ"))
        .expect("create ŞİĞÜ");
    assert_eq!(
        storage.create_character(&sample_character(acc2.id, 1, 0, "şi\u{0307}ğü")),
        Err(StorageError::CharacterNameTaken { world: 1 })
    );

    // 4. Delete frees slot immediately and holds the name for name_hold_days (7 days).
    let del_outcome = storage.delete_character(c_german.id).expect("soft delete straße");
    let expected_hold_until = clock.now() + 7 * SECS_PER_DAY;
    assert_eq!(del_outcome.name_held_until, Some(expected_hold_until));

    let list_after_del = storage.list_characters(acc1.id, 1).expect("list");
    assert_eq!(list_after_del.len(), 2);
    assert!(list_after_del.iter().all(|c| c.slot != 0));

    // Held name is refused (across case folding too) until the hold ends.
    let err_during_hold = storage
        .create_character(&sample_character(acc2.id, 1, 0, "STRASSE"))
        .expect_err("held name must be refused");
    assert!(err_during_hold.is_character_name_unavailable());
    assert_eq!(
        err_during_hold,
        StorageError::CharacterNameHeld {
            world: 1,
            until: expected_hold_until
        }
    );

    // 1 second before hold expiry -> still refused.
    clock.advance_secs(7 * SECS_PER_DAY - 1);
    assert!(matches!(
        storage.create_character(&sample_character(acc2.id, 1, 0, "Straße")),
        Err(StorageError::CharacterNameHeld { world: 1, .. })
    ));

    // Exactly 7 days -> hold ended, another player can take the name.
    clock.advance_secs(1);
    let reused = storage
        .create_character(&sample_character(acc2.id, 1, 0, "STRASSE"))
        .expect("name available after hold ends");
    assert_eq!(reused.name, "STRASSE");

    // 5. Restore within purge_days (even while own hold is active).
    let char_to_restore = storage
        .create_character(&sample_character(acc1.id, 1, 0, "Phoenix"))
        .expect("create Phoenix");
    storage
        .delete_character(char_to_restore.id)
        .expect("delete Phoenix");
    clock.advance_days(2);
    assert!(matches!(
        storage.create_character(&sample_character(acc2.id, 1, 1, "phoenix")),
        Err(StorageError::CharacterNameHeld { world: 1, .. })
    ));
    let restored = storage
        .restore_character(char_to_restore.id, None)
        .expect("restore Phoenix");
    assert!(!restored.is_deleted());
    assert_eq!(restored.slot, Some(0));
    assert_eq!(restored.name, "Phoenix");

    // Delete Phoenix again, occupy slot 0, and restore into slot 3.
    storage
        .delete_character(char_to_restore.id)
        .expect("delete Phoenix again");
    storage
        .create_character(&sample_character(acc1.id, 1, 0, "SlotZeroOccupant"))
        .expect("occupy slot 0");
    assert_eq!(
        storage.restore_character(char_to_restore.id, None),
        Err(StorageError::SlotOccupied { slot: 0 })
    );
    let restored_slot3 = storage
        .restore_character(char_to_restore.id, Some(3))
        .expect("restore into slot 3");
    assert_eq!(restored_slot3.slot, Some(3));

    // 6. Character is restorable up to purge_days and gone after purge_days.
    let doomed = storage
        .create_character(&sample_character(acc1.id, 1, 4, "DoomedHero"))
        .expect("create doomed");
    storage.delete_character(doomed.id).expect("delete doomed");

    clock.advance_days(29);
    let early_purge = storage.purge_expired(u32::MAX).expect("early purge");
    assert!(
        storage
            .load_character(doomed.id)
            .expect("load")
            .expect("still exists")
            .is_deleted()
    );
    assert_eq!(early_purge.purged_characters, 1);

    clock.advance_days(1);
    assert_eq!(
        storage.restore_character(doomed.id, None),
        Err(StorageError::CharacterPurgeExpired)
    );
    let final_purge = storage.purge_expired(u32::MAX).expect("final purge");
    assert_eq!(final_purge.purged_characters, 1);
    assert!(storage.load_character(doomed.id).expect("load").is_none());
    assert_eq!(
        storage.restore_character(doomed.id, None),
        Err(StorageError::CharacterNotFound)
    );
}

/// Defect 6: Rename holds record `character_id` so the owning character can rename back to its
/// own held name while every other character is blocked until the hold expires (CHA-003, CHA-008).
#[test]
fn rename_hold_allows_own_character_but_blocks_others() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let storage = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).expect("open");

    let acc1 = storage
        .create_account("OwnerOne", &fast_hash("password123"))
        .expect("acc1");
    let acc2 = storage
        .create_account("OtherTwo", &fast_hash("password123"))
        .expect("acc2");

    let char_a = storage
        .create_character(&sample_character(acc1.id, 1, 0, "Alpha"))
        .expect("create Alpha");
    let char_b = storage
        .create_character(&sample_character(acc2.id, 1, 0, "Gamma"))
        .expect("create Gamma");

    // Char A renames Alpha -> Beta. "alpha" is held for Char A.
    let renamed = storage
        .rename_character(char_a.id, "Beta")
        .expect("rename Alpha -> Beta");
    assert_eq!(renamed.name, "Beta");

    // Another character CANNOT create or rename to "ALPHA" during the hold.
    assert!(matches!(
        storage.create_character(&sample_character(acc2.id, 1, 1, "ALPHA")),
        Err(StorageError::CharacterNameHeld { world: 1, .. })
    ));
    assert!(matches!(
        storage.rename_character(char_b.id, "alpha"),
        Err(StorageError::CharacterNameHeld { world: 1, .. })
    ));

    // Char A CAN rename back to its own held name "Alpha" while the hold is still active!
    let renamed_back = storage
        .rename_character(char_a.id, "Alpha")
        .expect("own character can reclaim its held name");
    assert_eq!(renamed_back.name, "Alpha");

    // Now "beta" is held for Char A, blocking Char B until expiry.
    assert!(matches!(
        storage.rename_character(char_b.id, "BETA"),
        Err(StorageError::CharacterNameHeld { world: 1, .. })
    ));

    // Once hold expires, Char B can take "Beta".
    clock.advance_days(7);
    let b_beta = storage
        .rename_character(char_b.id, "Beta")
        .expect("other character can take Beta after expiry");
    assert_eq!(b_beta.name, "Beta");
}

/// Character slot ordering, move, save/load M5 state, and kv table.
#[test]
fn characters_slots_move_save_load_and_kv() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let storage = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let acc = storage
        .create_account("Adventurer", &fast_hash("password123"))
        .expect("create account");

    let c2 = storage
        .create_character(&sample_character(acc.id, 1, 2, "SlotTwo"))
        .expect("slot 2");
    let c0 = storage
        .create_character(&sample_character(acc.id, 1, 0, "SlotZero"))
        .expect("slot 0");
    let c1 = storage
        .create_character(&sample_character(acc.id, 1, 1, "SlotOne"))
        .expect("slot 1");

    let listed = storage.list_characters(acc.id, 1).expect("list");
    assert_eq!(listed.len(), 3);
    assert_eq!(listed[0].slot, 0);
    assert_eq!(listed[0].id, c0.id);
    assert_eq!(listed[1].slot, 1);
    assert_eq!(listed[1].id, c1.id);
    assert_eq!(listed[2].slot, 2);
    assert_eq!(listed[2].id, c2.id);

    // Case-only rename does not self-collide.
    let recased = storage
        .rename_character(c0.id, "SLOTZERO")
        .expect("case-only rename");
    assert_eq!(recased.name, "SLOTZERO");

    // Move character (zone, position, heading) and reject non-finite floats.
    assert!(matches!(
        storage.move_character(c0.id, 200, [f32::NAN, 0.0, 0.0], 0.0),
        Err(StorageError::InvalidInput(_))
    ));
    storage
        .move_character(c0.id, 202, [100.5, 12.25, -33.75], 2.25)
        .expect("move");
    let moved = storage.load_character(c0.id).expect("load").expect("some");
    assert_eq!(moved.state.zone, 202);
    assert_eq!(moved.state.position, [100.5, 12.25, -33.75]);
    assert_eq!(moved.state.heading, 2.25);

    // Save full CHA-005 M5 state and reload.
    let updated_state = CharacterState {
        zone: 305,
        position: [-50.0, 4.5, 99.25],
        heading: -0.75,
        level: 42,
        experience: 9_876_543,
        hp: 1450,
        mp: 820,
        stats: vec![
            StatValue { id: 1, value: 120 },
            StatValue { id: 2, value: 95 },
            StatValue { id: 3, value: -10 },
        ],
        money: 1_234_567_890,
        inventory: Default::default(),
        item_revision: 0,
        ..Default::default()
    };
    storage
        .save_character_state(c0.id, &updated_state)
        .expect("save state");
    let loaded = storage.load_character(c0.id).expect("load").expect("some");
    assert_eq!(loaded.state, updated_state);

    // Key-value table (SRV-020).
    assert_eq!(storage.kv_get("item_serial_next").expect("kv_get"), None);
    storage.kv_set("item_serial_next", "1001").expect("kv_set");
    assert_eq!(
        storage.kv_get("item_serial_next").expect("kv_get"),
        Some("1001".to_owned())
    );
    storage
        .kv_set("item_serial_next", "1002")
        .expect("kv_set overwrite");
    assert_eq!(
        storage.kv_get("item_serial_next").expect("kv_get"),
        Some("1002".to_owned())
    );
    assert!(storage.kv_delete("item_serial_next").expect("kv_delete"));
    assert!(!storage.kv_delete("item_serial_next").expect("kv_delete again"));
}

/// Defect 7: Only UNIQUE violations on the name index map to `AccountNameTaken` /
/// `CharacterNameTaken`; every other constraint violation maps to a backend error with detail.
#[test]
fn constraint_mapping_distinguishes_name_unique_from_other_constraints() {
    let dir = test_dir();
    let db_path = dir.path().join("constraints.sqlite");
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let storage = SqliteStorage::open(&db_path, StorageConfig::default(), clock).expect("open");

    // Add a non-name constraint (UNIQUE on password_hash via index) and a CHECK trigger on characters.
    {
        let raw = raw_open(&db_path).expect("raw open");
        raw.execute_batch(
            "CREATE UNIQUE INDEX idx_test_unique_pw ON accounts(password_hash);
             CREATE TRIGGER trg_test_char_check BEFORE INSERT ON characters
             WHEN NEW.nation = 250
             BEGIN
                 SELECT RAISE(ABORT, 'custom nation constraint failed');
             END;",
        )
        .expect("install test constraints");
    }

    let shared_hash = fast_hash("password123");
    let acc1 = storage
        .create_account("FirstAcc", &shared_hash)
        .expect("first acc");

    // Inserting a different account name with the same password_hash violates idx_test_unique_pw,
    // NOT accounts.name_folded -> must NOT map to AccountNameTaken!
    let err = storage
        .create_account("SecondAcc", &shared_hash)
        .expect_err("non-name unique constraint must fail");
    assert_ne!(err, StorageError::AccountNameTaken);
    match err {
        StorageError::Backend {
            message,
            retryable: false,
        } => {
            assert!(
                message.contains("password_hash"),
                "expected constraint detail in backend error, got: {message}"
            );
        }
        other => panic!("expected non-retryable Backend error with detail, got: {other:?}"),
    }

    // Triggering a non-name constraint on characters must NOT map to CharacterNameTaken or SlotOccupied!
    let mut c = sample_character(acc1.id, 1, 0, "TriggerChar");
    c.nation = 250;
    let cerr = storage
        .create_character(&c)
        .expect_err("trigger constraint must fail");
    assert!(
        !matches!(
            cerr,
            StorageError::CharacterNameTaken { .. } | StorageError::SlotOccupied { .. }
        ),
        "unexpected domain error: {cerr:?}"
    );
    match cerr {
        StorageError::Backend {
            message,
            retryable: false,
        } => {
            assert!(
                message.contains("custom nation constraint failed"),
                "expected constraint detail in backend error, got: {message}"
            );
        }
        other => panic!("expected non-retryable Backend error with detail, got: {other:?}"),
    }
}

/// Nit 2: Catch a panic in the worker per request (`catch_unwind`), reply with an error, and
/// keep the worker thread alive to serve subsequent requests.
#[test]
fn storage_task_catches_backend_panic_and_stays_alive() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let (mut faulty, _) = FaultyStorage::new(sqlite, 0, false);
    faulty.panic_on_key = Some("explode".to_owned());

    let (handle, worker) = spawn_storage_task(faulty, StorageTaskConfig::default()).expect("spawn");

    let panic_res = handle.kv_set("explode", "boom").expect("enqueue").recv_blocking();
    assert!(matches!(
        panic_res,
        Err(ReplyError::Storage(StorageError::Backend {
            retryable: false,
            ..
        }))
    ));

    // Worker is still alive and serves subsequent requests normally.
    handle
        .kv_set("after_panic", "still_alive")
        .expect("enqueue")
        .recv_blocking()
        .expect("succeeds after panic");
    assert_eq!(
        handle
            .kv_get("after_panic")
            .expect("enqueue")
            .recv_blocking()
            .expect("read"),
        Some("still_alive".to_owned())
    );

    drop(handle);
    worker.join().expect("worker exits cleanly");
}

/// Nit 3: Pre-queue size validation (name, password hash, kv_set value default 64 KiB cap)
/// and keyset-paginated `list_all_characters`.
#[test]
fn pre_queue_size_caps_and_paginated_list_all_characters() {
    assert_eq!(DEFAULT_MAX_KV_VALUE_BYTES, 64 * 1024);

    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).expect("open");
    let (handle, worker) = spawn_storage_task(sqlite, StorageTaskConfig::default()).expect("spawn");

    // Oversized name rejected before queueing.
    let huge_name = "a".repeat(handle.limits().max_name_bytes + 1);
    assert_eq!(
        handle.get_account_by_name(huge_name).expect_err("oversized name"),
        EnqueueError::InputTooLarge {
            field: "name",
            actual: handle.limits().max_name_bytes + 1,
            max: handle.limits().max_name_bytes,
        }
    );

    // kv_set value at exact 64 KiB limit succeeds; 64 KiB + 1 byte is rejected before queueing.
    let ok_val = "v".repeat(DEFAULT_MAX_KV_VALUE_BYTES);
    handle
        .kv_set("max_val", ok_val)
        .expect("64 KiB value ok")
        .recv_blocking()
        .expect("stored");

    let too_big_val = "v".repeat(DEFAULT_MAX_KV_VALUE_BYTES + 1);
    assert_eq!(
        handle
            .kv_set("too_big", too_big_val)
            .expect_err("64 KiB + 1 rejected"),
        EnqueueError::InputTooLarge {
            field: "kv_value",
            actual: DEFAULT_MAX_KV_VALUE_BYTES + 1,
            max: DEFAULT_MAX_KV_VALUE_BYTES,
        }
    );

    // Shared StorageLimits set once on StorageConfig is automatically enforced by StorageHandle.
    let small_limits = StorageLimits {
        max_password_hash_bytes: 32,
        ..StorageLimits::default()
    };
    let sqlite_small = SqliteStorage::open_in_memory(
        StorageConfig {
            limits: small_limits,
            ..StorageConfig::default()
        },
        clock,
    )
    .expect("open");
    let (handle_small, worker_small) =
        spawn_storage_task(sqlite_small, StorageTaskConfig::default()).expect("spawn small");
    assert_eq!(handle_small.limits(), small_limits);
    let phc = fast_hash("password123");
    assert!(matches!(
        handle_small.create_account("SmallCapUser", phc),
        Err(EnqueueError::InputTooLarge {
            field: "password_hash",
            max: 32,
            ..
        })
    ));
    drop(handle_small);
    worker_small.join().expect("join small");

    // Paginated list_all_characters across 5 characters (page size 2).
    let acc = handle
        .create_account("PageUser", fast_hash("password123"))
        .expect("enqueue")
        .recv_blocking()
        .expect("create account");
    let mut created_ids = Vec::new();
    for slot in 0..5_u8 {
        let ch = handle
            .create_character(sample_character(acc.id, 1, slot, &format!("Char{slot}")))
            .expect("enqueue")
            .recv_blocking()
            .expect("create char");
        created_ids.push(ch.id);
    }

    // limit = 0 returns empty page.
    assert!(
        handle
            .list_all_characters(Some(1), false, None, 0)
            .expect("enqueue")
            .recv_blocking()
            .expect("limit 0")
            .is_empty()
    );

    // Walk all pages of size 2 using keyset pagination (after_id).
    let mut collected = Vec::new();
    let mut cursor: Option<CharId> = None;
    loop {
        let page = handle
            .list_all_characters(Some(1), false, cursor, 2)
            .expect("enqueue")
            .recv_blocking()
            .expect("page");
        if page.is_empty() {
            break;
        }
        assert!(page.len() <= 2);
        cursor = page.last().map(|c| c.id);
        collected.extend(page.into_iter().map(|c| c.id));
    }
    assert_eq!(collected, created_ids);

    drop(handle);
    worker.join().expect("join");
}

/// ARCH-091 durability test: an acknowledged write through the storage task survives reopening the database.
#[test]
fn storage_task_acknowledged_write_survives_reopen() {
    let dir = test_dir();
    let db_path = dir.path().join("durable.sqlite");
    let clock = Arc::new(ManualClock::new(1_700_000_000));

    let (account_id, char_id, saved_state) = {
        let sqlite = SqliteStorage::open(&db_path, StorageConfig::default(), clock.clone()).expect("open");
        let (handle, worker) = spawn_storage_task(sqlite, StorageTaskConfig::default()).expect("spawn");

        let account = handle
            .create_account("DurableUser", fast_hash("supersecure99"))
            .expect("enqueue")
            .recv_blocking()
            .expect("create account");
        let character = handle
            .create_character(sample_character(account.id, 1, 0, "DurableHero"))
            .expect("enqueue")
            .recv_blocking()
            .expect("create character");

        let state = CharacterState {
            zone: 77,
            position: [11.0, 22.0, 33.0],
            heading: 0.5,
            level: 15,
            experience: 45_000,
            hp: 550,
            mp: 310,
            stats: vec![StatValue { id: 4, value: 88 }],
            money: 77_777,
            inventory: Default::default(),
            item_revision: 0,
            ..Default::default()
        };
        handle
            .save_character_state(character.id, state.clone())
            .expect("enqueue")
            .recv_blocking()
            .expect("save state");
        handle
            .kv_set("item_serial_next", "9001")
            .expect("enqueue")
            .recv_blocking()
            .expect("kv_set");

        drop(handle);
        worker.join().expect("worker join");
        (account.id, character.id, state)
    };

    let reopened = SqliteStorage::open(&db_path, StorageConfig::default(), clock).expect("reopen");
    let auth = reopened
        .get_account_with_hash_by_name("durableuser")
        .expect("lookup")
        .expect("exists");
    assert_eq!(auth.account.id, account_id);
    assert!(password::verify("supersecure99", &auth.password_hash).expect("verify"));

    let loaded = reopened
        .load_character(char_id)
        .expect("load")
        .expect("character exists");
    assert_eq!(loaded.name, "DurableHero");
    assert_eq!(loaded.state, saved_state);
    assert_eq!(
        reopened.kv_get("item_serial_next").expect("kv_get"),
        Some("9001".to_owned())
    );
}

/// Nit 1: `StorageReply` works seamlessly inside a Tokio runtime via both `.wait().await` and `.await`.
#[tokio::test]
async fn storage_task_async_await_works() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let (handle, worker) = spawn_storage_task(sqlite, StorageTaskConfig::default()).expect("spawn");

    let acc = handle
        .create_account("AsyncUser", fast_hash("password123"))
        .expect("enqueue")
        .wait()
        .await
        .expect("create via wait()");
    let found = handle
        .get_account_by_name("asyncuser")
        .expect("enqueue")
        .await
        .expect("lookup via .await")
        .expect("exists");
    assert_eq!(found.id, acc.id);

    drop(handle);
    worker.join().expect("join");
}

/// CHA-009 readiness, DelayedStorage test hook (T-ARCH-07), fire-and-forget saves (SRV-011),
/// and untrusted input bounds (ARCH-121).
#[test]
fn edge_cases_sealed_hook_fire_and_forget_and_bounds() {
    let dir = test_dir();
    let db_path = dir.path().join("edge.sqlite");
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let storage = SqliteStorage::open(&db_path, StorageConfig::default(), clock.clone()).expect("open");

    let acc1 = storage
        .create_account("EdgeOne", &fast_hash("password123"))
        .expect("acc1");
    let acc2 = storage
        .create_account("EdgeTwo", &fast_hash("password123"))
        .expect("acc2");

    // Input validation never panics (ARCH-121).
    let mut bad_char = sample_character(acc1.id, 1, 0, "");
    assert!(matches!(
        storage.create_character(&bad_char),
        Err(StorageError::InvalidInput(_))
    ));
    bad_char.name = "ValidName".to_owned();
    bad_char.state.level = 0;
    assert!(matches!(
        storage.create_character(&bad_char),
        Err(StorageError::InvalidInput(_))
    ));
    bad_char.state.level = 1;
    bad_char.state.money = u64::MAX;
    assert!(matches!(
        storage.create_character(&bad_char),
        Err(StorageError::InvalidInput(_))
    ));
    bad_char.state.money = 0;
    bad_char.state.heading = f32::INFINITY;
    assert!(matches!(
        storage.create_character(&bad_char),
        Err(StorageError::InvalidInput(_))
    ));

    // Invalid Argon2id configs return errors without panicking.
    assert!(
        password::hash(
            "password123",
            &PasswordHashConfig {
                salt_len: 4,
                ..fast_hash_config()
            }
        )
        .is_err()
    );
    assert!(
        password::hash(
            "password123",
            &PasswordHashConfig {
                output_len: 2,
                ..fast_hash_config()
            }
        )
        .is_err()
    );
    assert!(
        password::hash(
            "password123",
            &PasswordHashConfig {
                memory_kib: 0,
                ..fast_hash_config()
            }
        )
        .is_err()
    );
    assert!(EncodedPasswordHash::from_phc("not-a-phc").is_err());

    // CHA-009: a sealed character (account_id = NULL, slot = NULL) is not listed, cannot be
    // deleted, and keeps its name reserved across case folding.
    let sealed_char = storage
        .create_character(&sample_character(acc1.id, 1, 0, "SealedHero"))
        .expect("create");
    {
        let raw = raw_open(&db_path).expect("raw open");
        raw.execute(
            "UPDATE characters SET account_id = NULL, slot = NULL WHERE id = ?1",
            [i64::try_from(sealed_char.id.0).expect("id")],
        )
        .expect("simulate seal");
    }
    assert!(storage.list_characters(acc1.id, 1).expect("list").is_empty());
    assert_eq!(
        storage.delete_character(sealed_char.id),
        Err(StorageError::CharacterNotFound)
    );
    assert_eq!(
        storage.create_character(&sample_character(acc2.id, 1, 0, "sealedhero")),
        Err(StorageError::CharacterNameTaken { world: 1 })
    );

    // Restore fails if another player took the name after hold expiry, or holds it after deleting.
    let orig = storage
        .create_character(&sample_character(acc1.id, 1, 1, "Contested"))
        .expect("orig");
    storage.delete_character(orig.id).expect("del orig");
    clock.advance_days(7);
    let taker = storage
        .create_character(&sample_character(acc2.id, 1, 1, "CONTESTED"))
        .expect("taker");
    assert_eq!(
        storage.restore_character(orig.id, None),
        Err(StorageError::CharacterNameTaken { world: 1 })
    );
    storage.delete_character(taker.id).expect("del taker");
    assert!(matches!(
        storage.restore_character(orig.id, None),
        Err(StorageError::CharacterNameHeld { world: 1, .. })
    ));

    // list_all_characters filters by world and deleted flag.
    let active_w1 = storage
        .list_all_characters(Some(1), false, None, 100)
        .expect("active w1");
    assert_eq!(active_w1.len(), 1);
    let all_w1 = storage
        .list_all_characters(Some(1), true, None, 100)
        .expect("all w1");
    assert_eq!(all_w1.len(), 3);

    // The DelayedStorage hook (T-ARCH-07) is timed in `storage_task_timing`
    // (`delayed_storage_slows_writes_while_reads_stay_fast`).

    // StorageTask rejects queue_capacity == 0, and executes fire-and-forget saves even if reply dropped.
    let zero_mem = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).expect("mem");
    assert!(matches!(
        spawn_storage_task(
            zero_mem,
            StorageTaskConfig {
                queue_capacity: 0,
                ..StorageTaskConfig::default()
            }
        ),
        Err(StorageError::InvalidInput(_))
    ));

    let mem2 = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("mem2");
    let (flaky, attempts) = FaultyStorage::new(mem2, 1, true);
    let (handle, worker) = spawn_storage_task(
        flaky,
        StorageTaskConfig {
            queue_capacity: 8,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 2,
            // A retry due at once: the read below waits on the key's order, not on a clock.
            initial_retry_backoff: Duration::ZERO,
            max_retry_backoff: Duration::ZERO,
        },
    )
    .expect("spawn");
    let dropped_reply = handle.kv_set("bg_save", "ok").expect("enqueue");
    drop(dropped_reply);
    // Because `kv_get("bg_save")` shares the same OrderKey::Kv("bg_save"), it waits in per-key
    // FIFO order behind the retrying write and observes "ok" without any sleep!
    let val = handle
        .kv_get("bg_save")
        .expect("enqueue")
        .recv_blocking()
        .expect("read");
    assert_eq!(val, Some("ok".to_owned()));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    drop(handle);
    worker.join().expect("join");
}

/// CHA-003: `get_character_by_name(world, name)` finds live (not deleted, not sealed) characters
/// by Unicode case-folded name per world through both `SqliteStorage` and `StorageHandle`.
#[test]
fn get_character_by_name_finds_live_folded_and_excludes_deleted_sealed_and_other_worlds() {
    let dir = test_dir();
    let db_path = dir.path().join("lookup.sqlite");
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite = SqliteStorage::open(&db_path, StorageConfig::default(), clock).expect("open");

    let acc1 = sqlite
        .create_account("LookupOne", &fast_hash("password123"))
        .expect("acc1");
    let acc2 = sqlite
        .create_account("LookupTwo", &fast_hash("password123"))
        .expect("acc2");

    let c_w1 = sqlite
        .create_character(&sample_character(acc1.id, 1, 0, "straße"))
        .expect("c_w1");
    let c_greek = sqlite
        .create_character(&sample_character(acc1.id, 1, 1, "ΟΔΟΣ"))
        .expect("c_greek");
    let c_turkish = sqlite
        .create_character(&sample_character(acc1.id, 1, 2, "ŞİĞÜ"))
        .expect("c_turkish");
    let c_w2 = sqlite
        .create_character(&sample_character(acc2.id, 2, 0, "STRASSE"))
        .expect("c_w2");
    let c_sealed = sqlite
        .create_character(&sample_character(acc2.id, 1, 0, "SealedOne"))
        .expect("c_sealed");

    // Simulate CHA-009 seal (account_id = NULL, slot = NULL).
    {
        let raw = raw_open(&db_path).expect("raw open");
        raw.execute(
            "UPDATE characters SET account_id = NULL, slot = NULL WHERE id = ?1",
            [i64::try_from(c_sealed.id.0).expect("id")],
        )
        .expect("seal");
    }

    // Direct SqliteStorage lookups across case & Unicode case folding and world boundaries.
    let found_german = sqlite
        .get_character_by_name(1, "STRASSE")
        .expect("lookup german")
        .expect("found");
    assert_eq!(found_german.id, c_w1.id);
    assert_eq!(found_german.name, "straße");

    let found_greek = sqlite
        .get_character_by_name(1, "ΟΔΟς")
        .expect("lookup greek")
        .expect("found");
    assert_eq!(found_greek.id, c_greek.id);

    let found_turkish = sqlite
        .get_character_by_name(1, "şi\u{0307}ğü")
        .expect("lookup turkish")
        .expect("found");
    assert_eq!(found_turkish.id, c_turkish.id);

    // World 2 returns world 2's character; world 3 returns None.
    let found_w2 = sqlite
        .get_character_by_name(2, "straße")
        .expect("lookup w2")
        .expect("found");
    assert_eq!(found_w2.id, c_w2.id);
    assert!(sqlite.get_character_by_name(3, "STRASSE").expect("w3").is_none());

    // Sealed character is NOT live -> returns None.
    assert!(
        sqlite
            .get_character_by_name(1, "sealedone")
            .expect("sealed")
            .is_none()
    );

    // Empty name returns None; oversized name returns InputTooLarge.
    assert!(sqlite.get_character_by_name(1, "").expect("empty").is_none());
    let huge = "a".repeat(sqlite.limits().max_name_bytes + 1);
    assert!(matches!(
        sqlite.get_character_by_name(1, &huge),
        Err(StorageError::InputTooLarge { field: "name", .. })
    ));

    // Soft-deleted character is excluded; restoring brings it back; rename updates lookup.
    sqlite.delete_character(c_w1.id).expect("delete");
    assert!(
        sqlite
            .get_character_by_name(1, "STRASSE")
            .expect("deleted lookup")
            .is_none()
    );
    sqlite.restore_character(c_w1.id, None).expect("restore");
    assert_eq!(
        sqlite
            .get_character_by_name(1, "STRASSE")
            .expect("restored lookup")
            .expect("found")
            .id,
        c_w1.id
    );
    sqlite.rename_character(c_w1.id, "NeueStraße").expect("rename");
    assert!(
        sqlite
            .get_character_by_name(1, "STRASSE")
            .expect("old name")
            .is_none()
    );

    // StorageHandle lookup (including pre-queue size check).
    let (handle, worker) = spawn_storage_task(sqlite, StorageTaskConfig::default()).expect("spawn");
    let via_task = handle
        .get_character_by_name(1, "NEUESTRASSE")
        .expect("enqueue")
        .recv_blocking()
        .expect("reply")
        .expect("found via task");
    assert_eq!(via_task.id, c_w1.id);
    assert_eq!(via_task.name, "NeueStraße");

    assert!(matches!(
        handle.get_character_by_name(1, huge),
        Err(EnqueueError::InputTooLarge { field: "name", .. })
    ));

    drop(handle);
    worker.join().expect("join");
}

#[tokio::test]
async fn name_available_uses_world_folded_live_and_sealed_names_and_clocked_holds() {
    let dir = test_dir();
    let path = dir.path().join("availability.sqlite");
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let storage = SqliteStorage::open(&path, StorageConfig::default(), clock.clone()).unwrap();
    let id = storage
        .create_account("Names", &fast_hash("sample password"))
        .unwrap()
        .id;
    let live = storage
        .create_character(&sample_character(id, 1, 0, "Straße"))
        .unwrap();
    let sealed = storage
        .create_character(&sample_character(id, 1, 1, "Sealed"))
        .unwrap();
    raw_open(&path)
        .unwrap()
        .execute(
            "UPDATE characters SET account_id = NULL, slot = NULL WHERE id = ?1",
            [i64::try_from(sealed.id.0).unwrap()],
        )
        .unwrap();
    assert!(!storage.name_available(1, "STRASSE", clock.now()).unwrap());
    assert!(storage.name_available(2, "STRASSE", clock.now()).unwrap());
    assert!(!storage.name_available(1, "sEaLeD", clock.now()).unwrap());
    let until = storage
        .delete_character(live.id)
        .unwrap()
        .name_held_until
        .unwrap();

    let (handle, worker) = spawn_storage_task(storage, StorageTaskConfig::default()).unwrap();
    clock.set(until - 1);
    assert!(
        !handle
            .name_available(1, "STRASSE", clock.now())
            .unwrap()
            .await
            .unwrap()
    );
    clock.set(until);
    assert!(
        handle
            .name_available(1, "STRASSE", clock.now())
            .unwrap()
            .await
            .unwrap()
    );
    assert!(
        !handle
            .name_available(1, "sealed", clock.now())
            .unwrap()
            .await
            .unwrap()
    );
    drop(handle);
    worker.join().unwrap();
}

#[tokio::test]
async fn t_isv_13_audit_kinds_and_atomic_transfer_rollback() {
    use cs_storage::{ItemHoldings, ItemLogEntry, ItemLogKind, ItemParty, ItemTransfer, StorageOwner};

    let temp = test_dir();
    let file = temp.path().join("transfers.sqlite");
    let sqlite = SqliteStorage::open_default(&file).unwrap();
    let account = sqlite.create_account("trader", &fast_hash("a-password")).unwrap();
    let (store, worker) = spawn_storage_task(sqlite, StorageTaskConfig::default()).unwrap();
    let base = sample_character(account.id, 0, 0, "Aster");
    let a = store.create_character(base.clone()).unwrap().await.unwrap();
    let mut b = base;
    b.name = "Birch".into();
    b.slot = 1;
    let b = store.create_character(b).unwrap().await.unwrap();
    let slot = item_slot(17, 0);
    let mut old = a.state;
    old.inventory = vec![slot.clone()].into();
    old.skill_points = [(1, 5)].into();
    old.stats.push(StatValue { id: 7, value: 9 });
    store
        .save_character_state(a.id, old.clone())
        .unwrap()
        .await
        .unwrap();
    let owner = |id, name: &str| ItemParty::Character {
        id,
        name: name.into(),
    };
    let entries: Vec<_> = ItemLogKind::ALL
        .iter()
        .map(|&kind| ItemLogEntry {
            time: 100,
            kind,
            item: Some(slot.item.clone()),
            related_serial: None,
            from: Some(owner(a.id, "Aster")),
            to: Some(owner(b.id, "Birch")),
            zone: 101,
            money: 10,
        })
        .collect();
    let transfer = ItemTransfer {
        quests: Default::default(),
        characters: vec![
            (
                a.id,
                ItemHoldings {
                    slots: vec![],
                    money: 240,
                    revision: 0,
                },
            ),
            (
                b.id,
                ItemHoldings {
                    slots: vec![slot.clone()],
                    money: 260,
                    revision: 0,
                },
            ),
        ],
        storage: None,
        log: entries,
    };
    let mut invalid = transfer.clone();
    invalid.characters[0].1.slots.push(slot.clone());
    assert!(store.commit_item_transfer(invalid).unwrap().await.is_err());
    assert_eq!(
        store.load_character(a.id).unwrap().await.unwrap().unwrap().state,
        old
    );
    assert_eq!(
        store.load_character(b.id).unwrap().await.unwrap().unwrap().state,
        b.state
    );
    let query = raw_open(&file).unwrap();
    let logs = |query: &rusqlite::Connection| -> i64 {
        query
            .query_row("SELECT count(*) FROM item_log", [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(logs(&query), 0);
    store
        .commit_item_transfer(transfer.clone())
        .unwrap()
        .await
        .unwrap();
    assert_eq!(logs(&query), ItemLogKind::ALL.len() as i64);
    let kinds = query
        .prepare("SELECT kind FROM item_log ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        kinds,
        ItemLogKind::ALL
            .iter()
            .map(|kind| kind.as_str())
            .collect::<Vec<_>>()
    );
    assert!(store.commit_item_transfer(transfer).unwrap().await.is_err());
    let mut stale = old.clone();
    stale.skill_points.insert(1, 6);
    stale.stats.last_mut().unwrap().value = 8;
    store.save_character_state(a.id, stale).unwrap().await.unwrap();
    let saved = store.load_character(a.id).unwrap().await.unwrap().unwrap().state;
    assert!(saved.inventory.is_empty());
    assert_eq!(saved.skill_points, old.skill_points);
    assert_eq!(saved.stats, old.stats);
    let other = store.load_character(b.id).unwrap().await.unwrap().unwrap().state;
    assert_eq!(
        (&*other.inventory, other.money, other.item_revision),
        (&[slot.clone()][..], 260, 1)
    );
    assert_eq!(logs(&query), ItemLogKind::ALL.len() as i64);

    let owner = StorageOwner::Account(0, account.id);
    let mut stored = slot;
    stored.place.area = 2;
    stored.item.expires = Some(1);
    let bank = ItemHoldings {
        slots: vec![stored],
        money: 60,
        revision: 0,
    };
    let deposit = ItemTransfer {
        quests: Default::default(),
        characters: vec![(
            b.id,
            ItemHoldings {
                slots: vec![],
                money: 200,
                revision: 1,
            },
        )],
        storage: Some((owner, bank.clone())),
        log: vec![],
    };
    store
        .commit_item_transfer(deposit.clone())
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        store.load_item_storage(owner, 2).unwrap().await.unwrap(),
        ItemHoldings { revision: 1, ..bank }
    );
    assert!(store.commit_item_transfer(deposit).unwrap().await.is_err());
    let opened = store.open_item_storage(owner, 2, 101).unwrap().await.unwrap();
    assert_eq!((opened.slots.len(), opened.money, opened.revision), (0, 60, 2));
    assert_eq!(
        store.open_item_storage(owner, 2, 101).unwrap().await.unwrap(),
        opened
    );
    assert_eq!(logs(&query), ItemLogKind::ALL.len() as i64 + 1);
    assert_eq!(
        store.prune_item_log(i64::MAX, u32::MAX).unwrap().await.unwrap(),
        ItemLogKind::ALL.len() as i64 + 1
    );
    assert_eq!(logs(&query), 0);
    drop(store);
    worker.join().unwrap();
}

#[test]
#[allow(clippy::unwrap_used)]
fn t_sks_11_skill_state_round_trips_and_replaces_in_character_save() {
    use cs_storage::{Cooldown, CooldownKey, SkillTimers, StatusInstance, StatusTime};

    let dir = test_dir();
    let path = dir.path().join("skills.sqlite");
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let config = StorageConfig::default();
    let storage = SqliteStorage::open(&path, config.clone(), clock.clone()).unwrap();
    let account = storage
        .create_account("SkillOwner", &fast_hash("synthetic password"))
        .unwrap();
    let mut seed = sample_character(account.id, 1, 0, "SkillCharacter");
    seed.state.stats.push(StatValue { id: 7, value: 12 });
    seed.state.skill_points = [(2, 6), (15, u16::MAX)].into();
    seed.state.last_death_loss = u64::MAX;
    seed.state.last_killer_player = true;
    let timed = StatusInstance {
        status: 42,
        skill: Some(u32::MAX),
        item: Some(12),
        beneficial: false,
        time: StatusTime::RemainingMillis(StatusTime::MAX_REMAINING_MS),
        mods: vec![0, 13, 255, 0],
        form: Some(6),
        source_name: Some("Source".into()),
        extended: true,
    };
    seed.state.skill_timers = SkillTimers {
        statuses: vec![
            timed.clone(),
            StatusInstance {
                time: StatusTime::EndUtc(1_700_000_000_050),
                ..timed.clone()
            },
            StatusInstance {
                status: 1023,
                skill: None,
                item: None,
                beneficial: true,
                time: StatusTime::Untimed,
                mods: Vec::new(),
                form: None,
                source_name: None,
                extended: false,
            },
        ],
        cooldowns: vec![
            Cooldown {
                key: CooldownKey::Group(6),
                end_utc: 1_700_000_000_100,
            },
            Cooldown {
                key: CooldownKey::Skill(6),
                end_utc: 1_700_000_000_050,
            },
        ],
    };
    let created = storage.create_character(&seed).unwrap();
    assert_eq!(
        storage.load_character(created.id).unwrap().unwrap().state,
        seed.state
    );

    let mut saved = seed.state;
    saved.skill_points = [(2, 7)].into();
    saved.stats.last_mut().unwrap().value = 11;
    saved.skill_timers.statuses = vec![timed];
    saved.skill_timers.cooldowns.truncate(1);
    saved.last_death_loss = 9;
    saved.last_killer_player = false;
    storage.save_character_state(created.id, &saved).unwrap();
    drop(storage);

    let storage = SqliteStorage::open(&path, config, clock).unwrap();
    assert_eq!(storage.load_character(created.id).unwrap().unwrap().state, saved);

    let mut rejected = saved.clone();
    rejected.skill_points.insert(0, 1);
    rejected.last_death_loss = 50;
    rejected.hp = 1;
    assert!(storage.save_character_state(created.id, &rejected).is_err());
    assert_eq!(storage.load_character(created.id).unwrap().unwrap().state, saved);

    let mut rejected = saved.clone();
    rejected.skill_timers.statuses[0].time = StatusTime::RemainingMillis(StatusTime::MAX_REMAINING_MS + 1);
    assert!(storage.save_character_state(created.id, &rejected).is_err());
    assert_eq!(storage.load_character(created.id).unwrap().unwrap().state, saved);

    saved.skill_points.clear();
    saved.skill_timers = SkillTimers::default();
    storage.save_character_state(created.id, &saved).unwrap();
    assert_eq!(storage.load_character(created.id).unwrap().unwrap().state, saved);
}

#[test]
#[allow(clippy::unwrap_used)]
fn t_sks_11_migrates_m8_character_and_preserves_existing_state() {
    let dir = test_dir();
    let path = dir.path().join("m8.sqlite");
    let conn = raw_open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
    ).unwrap();
    for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 2) {
        conn.execute_batch(migration.sql).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations VALUES (?1, ?2, 0)",
            rusqlite::params![migration.version, migration.name],
        )
        .unwrap();
    }
    conn.pragma_update(None, "user_version", 2).unwrap();
    conn.execute_batch(
        "INSERT INTO characters (id, name, name_folded, world, nation, race, class, hp, stats,
                                created_at, last_saved_at, item_revision)
         VALUES (12, 'Veteran', 'veteran', 1, 2, 3, 4, 17, '[{\"id\":7,\"value\":13}]', 1, 2, 3);",
    )
    .unwrap();
    drop(conn);

    let storage =
        SqliteStorage::open(&path, StorageConfig::default(), Arc::new(ManualClock::new(3))).unwrap();
    assert_eq!(storage.schema_version().unwrap(), LATEST_SCHEMA_VERSION);
    assert!(storage.migrate().unwrap().applied.is_empty());
    let character = storage.load_character(CharId(12)).unwrap().unwrap();
    assert_eq!(character.state.hp, 17);
    assert_eq!(character.state.stats, [StatValue { id: 7, value: 13 }]);
    assert_eq!(character.state.item_revision, 3);
    assert!(character.state.skill_points.is_empty());
    assert_eq!(character.state.skill_timers, cs_storage::SkillTimers::default());
    assert_eq!(character.state.last_death_loss, 0);
    assert!(!character.state.last_killer_player);
}

#[test]
#[allow(clippy::unwrap_used)]
fn t_nqs_15_m10_durable_state_survives_database_reopen() {
    use cs_storage::world::{QuestRecord, SavedBind, VariableScope, WorldRequest, WorldResponse};

    let dir = test_dir();
    let database = dir.path().join("world.sqlite");
    let store = SqliteStorage::open_default(&database).unwrap();
    let account = store.create_account("Owner", &fast_hash("password123")).unwrap();
    let id = store
        .create_character(&sample_character(account.id, 1, 0, "Adventurer"))
        .unwrap()
        .id;
    let bind = SavedBind {
        zone: 19,
        id: u16::MAX,
    };
    let quest = QuestRecord {
        quest: u32::MAX,
        status: "ready".into(),
        step: 2,
        variant: 1,
        counters: [u32::MAX, 2, 3, 4],
        completions: 5,
        started_at: Some(76),
        completed_at: Some(123),
    };
    let clock = "world.1.clock";
    for request in [
        WorldRequest::SaveBind(id, bind),
        WorldRequest::SetQuest(id, quest.clone()),
        WorldRequest::Variable(
            VariableScope::Character(id),
            "history.kill".into(),
            Some(i64::MIN),
        ),
        WorldRequest::Variable(VariableScope::World(1), "history.kill".into(), Some(i64::MAX)),
        WorldRequest::WriteState(clock.into(), "saved clock and weather".into()),
    ] {
        store.world_request(&request).unwrap();
    }
    drop(store);
    let raw = raw_open(&database).unwrap();
    raw.execute(
        "INSERT INTO script_log(time, character, event, tag, \"values\") VALUES (12, ?1, 2, 'old', '[4]'), (40, ?1, 3, 'keep', '[5]');",
        [i64::try_from(id.0).unwrap()],
    ).unwrap();
    drop(raw);

    let store = SqliteStorage::open_default(&database).unwrap();
    assert_eq!(
        store.load_character(id).unwrap().unwrap().state.events.bind,
        Some((bind.zone, bind.id))
    );
    assert!(matches!(store.world_request(&WorldRequest::Quests(id)).unwrap(),
        WorldResponse::Quests(records) if records == [quest]));
    for (scope, expected) in [
        (VariableScope::Character(id), Some(i64::MIN)),
        (VariableScope::World(1), Some(i64::MAX)),
        (VariableScope::World(2), None),
    ] {
        assert!(
            matches!(store.world_request(&WorldRequest::Variable(scope, "history.kill".into(), None)).unwrap(),
            WorldResponse::Variable(value) if value == expected)
        );
    }
    assert!(
        matches!(store.world_request(&WorldRequest::ReadState(clock.into())).unwrap(),
        WorldResponse::State(Some(value)) if value == "saved clock and weather")
    );
    store.world_request(&WorldRequest::PruneScriptLog(20)).unwrap();
    let raw = raw_open(&database).unwrap();
    let log: (String, String) = raw
        .query_row("SELECT tag, \"values\" FROM script_log", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(log, ("keep".into(), "[5]".into()));
    assert_eq!(
        raw.query_row("SELECT count(*) FROM script_log", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn t_war_13_war_commit_ack_retention_and_world_isolation() {
    use cs_storage::{WarCommit, WarCount, WarInstance, WarPhase, WarResult};

    let dir = test_dir();
    let path = dir.path().join("war.sqlite");
    let db = SqliteStorage::open_default(&path).unwrap();
    // That a commit is not acknowledged before its write is timed in `storage_task_timing`
    // (`t_war_13_war_commit_is_not_acknowledged_before_its_write`).
    let (storage, worker) = spawn_storage_task(db, StorageTaskConfig::default()).unwrap();
    let instance = WarInstance {
        war: 4,
        state: WarPhase::Open,
        opened: 123,
        scheduled_end: Some(456),
        closing_started: None,
        next_step: 0,
        winner: None,
        counts: [(1, WarCount { kills: 2, dead: 1 })].into(),
        owners: [(7, 1)].into(),
        captures: [(1, 1)].into(),
        tallies: Default::default(),
        progress: Default::default(),
    };
    let mut commit = WarCommit {
        world: 1,
        instance: instance.clone(),
        result: None,
        results_kept: 1,
        payout: None,
    };
    storage.commit_war(commit.clone()).unwrap().await.unwrap();
    assert_eq!(
        storage.stored_wars(1).unwrap().await.unwrap().instances,
        [instance]
    );

    // Two consecutive instances in the same UTC second are separate results.
    for winner in [1, 2] {
        commit.instance.state = WarPhase::Open;
        commit.instance.winner = None;
        commit.result = None;
        storage.commit_war(commit.clone()).unwrap().await.unwrap();
        commit.instance.state = WarPhase::Closed;
        commit.instance.winner = Some(winner);
        commit.result = Some(WarResult {
            closed: 140,
            cleared: false,
            scores: [(winner, 4)].into(),
            top_three: Default::default(),
        });
        storage.commit_war(commit.clone()).unwrap().await.unwrap();
    }
    storage.commit_war(commit.clone()).unwrap().await.unwrap();
    assert_eq!(
        storage.stored_wars(1).unwrap().await.unwrap().last_winners[&4],
        Some(2)
    );
    assert!(
        storage
            .stored_wars(2)
            .unwrap()
            .await
            .unwrap()
            .instances
            .is_empty()
    );
    drop(storage);
    worker.join().unwrap();

    let conn = raw_open(path).unwrap();
    let (winner, kept) = conn
        .query_row("SELECT winner, count(*) FROM war_results", [], |row| {
            Ok((row.get::<_, u8>(0)?, row.get::<_, u32>(1)?))
        })
        .unwrap();
    assert_eq!((winner, kept), (2, 1));
    let commanders: String = conn
        .query_row("SELECT commanders FROM war_instances", [], |row| row.get(0))
        .unwrap();
    assert_eq!(commanders, "{}");
}

#[test]
#[allow(clippy::unwrap_used)]
fn css_091_ranking_snapshots_replace_atomically_and_stay_scoped() {
    use cs_storage::clans::{Request, Response};
    use cs_storage::rankings::{Entry, Snapshot};
    use cs_storage::world::{WorldRequest, WorldResponse};

    let dir = test_dir();
    let path = dir.path().join("rankings.sqlite");
    let store = SqliteStorage::open_default(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), LATEST_SCHEMA_VERSION);
    let entry = Entry {
        subject: 42,
        name: "Veteran".into(),
        nation: 2,
        clan: 7,
        place: 1,
        score: -6,
        change: 3,
    };
    let original = Snapshot {
        computed: 100,
        lists: [(0, vec![entry.clone()])].into(),
    };
    let empty = Snapshot {
        computed: 101,
        lists: Default::default(),
    };
    let commit = |store: &SqliteStorage, world, ranking, snapshot| {
        store.world_request(&WorldRequest::Clan(Box::new(Request::CommitRanking {
            world,
            ranking,
            snapshot,
            clan_changes: Vec::new(),
        })))
    };
    let load = |store: &SqliteStorage, world| {
        let WorldResponse::Clan(Response::Snapshot { rankings, .. }) = store
            .world_request(&WorldRequest::Clan(Box::new(Request::Load(world))))
            .unwrap()
        else {
            unreachable!("expected a clan snapshot");
        };
        rankings
    };
    assert!(load(&store, 1).is_empty());
    commit(&store, 1, 3, original.clone()).unwrap();
    commit(&store, 1, 4, original.clone()).unwrap();
    commit(&store, 2, 3, original.clone()).unwrap();

    let invalid = Snapshot {
        computed: 102,
        lists: [(0, vec![entry.clone(), entry.clone()])].into(),
    };
    assert!(commit(&store, 1, 3, invalid).is_err());
    assert_eq!(load(&store, 1).get(&3), Some(&original));

    commit(&store, 1, 3, empty.clone()).unwrap();
    drop(store);
    let reopened = SqliteStorage::open_default(&path).unwrap();
    assert_eq!(load(&reopened, 1), [(3, empty), (4, original.clone())].into());
    assert_eq!(load(&reopened, 2), [(3, original)].into());
}

#[test]
#[allow(clippy::unwrap_used)]
fn css_155_migration_010_upgrades_existing_schema_9_data() {
    use cs_storage::clans::{Request, Response};
    use cs_storage::world::{WorldRequest, WorldResponse};

    let dir = test_dir();
    let path = dir.path().join("v9.sqlite");
    let conn = raw_open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
    ).unwrap();
    for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 9) {
        conn.execute_batch(migration.sql).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations VALUES (?1, ?2, 0)",
            rusqlite::params![migration.version, migration.name],
        )
        .unwrap();
    }
    conn.pragma_update(None, "user_version", 9).unwrap();
    conn.execute_batch(
        "INSERT INTO characters (id, name, name_folded, world, nation, race, class, level, created_at, last_saved_at)
         VALUES (12, 'Veteran', 'veteran', 1, 2, 3, 4, 17, 1, 2);
         INSERT INTO clans (id, world, nation, name, name_folded, chief, tier, grade, created)
         VALUES (7, 1, 2, 'Gold', 'gold', 12, 1, 3, 1);",
    ).unwrap();
    drop(conn);

    let store =
        SqliteStorage::open_unmigrated(&path, StorageConfig::default(), Arc::new(ManualClock::new(3)))
            .unwrap();
    let migrated = store.migrate().unwrap();
    assert_eq!(
        (migrated.from_version, migrated.to_version),
        (9, LATEST_SCHEMA_VERSION)
    );
    assert_eq!(
        migrated.applied,
        MIGRATIONS
            .iter()
            .filter(|m| m.version > 9)
            .map(|m| m.version)
            .collect::<Vec<_>>()
    );
    assert!(store.migrate().unwrap().applied.is_empty());
    assert_eq!(store.load_character(CharId(12)).unwrap().unwrap().state.level, 17);
    let WorldResponse::Clan(Response::Snapshot { clans, rankings, .. }) = store
        .world_request(&WorldRequest::Clan(Box::new(Request::Load(1))))
        .unwrap()
    else {
        unreachable!("expected a clan snapshot");
    };
    assert_eq!(
        clans.first().map(|clan| (clan.id, clan.name.as_str())),
        Some((7, "Gold"))
    );
    assert!(rankings.is_empty());
}

#[test]
fn css_142_css_155_fresh_011_records_each_rename_source() {
    use cs_storage::clans::{Clan, Member, Request, Response};
    use cs_storage::world::{NameChangeRecord, NameSource, NameSubject, Rename, WorldRequest, WorldResponse};

    let dir = test_dir();
    let path = dir.path().join("fresh-011.sqlite");
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let db = SqliteStorage::open_unmigrated(&path, StorageConfig::default(), clock.clone()).expect("open");
    let migrated = db.migrate().expect("migrate");
    assert_eq!(
        (migrated.from_version, migrated.to_version),
        (0, LATEST_SCHEMA_VERSION)
    );
    assert!(migrated.applied.contains(&11));

    let account = db
        .create_account("Historian", &fast_hash("password123"))
        .expect("account");
    let id = db
        .create_character(&sample_character(account.id, 1, 0, "First"))
        .expect("character")
        .id;
    let admin = db.rename_character(id, "Second").expect("admin rename");
    assert_eq!(admin.name, "Second");
    let chief = Member {
        character: id,
        clan: 0,
        name: admin.name,
        level: 1,
        class: 3,
        duty: 1,
        joined: 1,
        donated: 0,
        last_online: 1,
        note: String::new(),
    };
    let clan = Clan::new(1, "OldClan".into(), id, 1, 5, 1);
    let WorldResponse::Clan(Response::Created(clan)) = db
        .world_request(&WorldRequest::Clan(Box::new(Request::Create {
            world: 1,
            clan,
            chief,
            payment: None,
        })))
        .expect("create clan")
    else {
        panic!("clan was not created")
    };

    let character = NameSubject::Character(id);
    let clan = NameSubject::Clan(clan);
    let item = NameSource::Item {
        actor: id,
        serial: u64::MAX,
    };
    for (subject, old, name, source) in [
        (character, "Second", "Third", item),
        (character, "Third", "Fourth", NameSource::Gm(id)),
        (clan, "OldClan", "NewClan", NameSource::Service(id)),
    ] {
        let WorldResponse::Renamed(previous) = db
            .world_request(&WorldRequest::Rename(Box::new(Rename {
                world: 1,
                subject,
                name: name.to_owned(),
                payment: None,
                clan_hold_seconds: 86400,
                source,
            })))
            .expect("rename")
        else {
            panic!("rename did not succeed")
        };
        assert_eq!(previous, old);
    }

    let history = |world, subject, limit| {
        let WorldResponse::NameHistory(records) = db
            .world_request(&WorldRequest::NameHistory(world, subject, limit))
            .expect("read history")
        else {
            panic!("missing history response")
        };
        records
    };
    let record = |old: &str, new: &str, source| NameChangeRecord {
        old_name: old.into(),
        new_name: new.into(),
        time: 1_700_000_000,
        source,
    };
    let latest = record("Third", "Fourth", NameSource::Gm(id));
    assert_eq!(
        history(1, character, 20),
        [
            latest.clone(),
            record("Second", "Third", item),
            record("First", "Second", NameSource::Administrator),
        ]
    );
    assert_eq!(history(1, character, 1), [latest]);
    assert_eq!(
        history(1, clan, 20),
        [record("OldClan", "NewClan", NameSource::Service(id))]
    );
    assert!(history(2, character, 20).is_empty());

    let conn = raw_open(&path).expect("inspect schema");
    let name: String = conn
        .query_row(
            "SELECT name FROM schema_migrations WHERE version = 11",
            [],
            |row| row.get(0),
        )
        .expect("migration name");
    assert_eq!(name, "m11_name_changes");
    conn.execute_batch(
        "CREATE TRIGGER reject_name_history BEFORE INSERT ON name_changes
        BEGIN SELECT RAISE(ABORT, 'synthetic history failure'); END;",
    )
    .expect("inject failure");
    assert!(db.rename_character(id, "Rejected").is_err());
    assert_eq!(
        db.load_character(id).expect("load").expect("character").name,
        "Fourth"
    );
    assert_eq!(history(1, character, 20).len(), 3);
    assert!(
        db.name_available(1, "Rejected", 1_700_000_000)
            .expect("free name")
    );
}

#[test]
fn css_155_upgrades_010_and_preserves_existing_rankings_and_characters() {
    use cs_storage::world::{NameSource, NameSubject, WorldRequest, WorldResponse};

    let dir = test_dir();
    let path = dir.path().join("upgrade-010.sqlite");
    let conn = raw_open(&path).expect("open 010");
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
    ).expect("migration metadata");
    for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 10) {
        conn.execute_batch(migration.sql).expect("historical migration");
        conn.execute(
            "INSERT INTO schema_migrations VALUES (?, ?, 0)",
            rusqlite::params![migration.version, migration.name],
        )
        .expect("stamp migration");
    }
    conn.pragma_update(None, "user_version", 10).expect("stamp 010");
    conn.execute_batch(
        "INSERT INTO characters (id, world, name, name_folded, nation, race, class, created_at, last_saved_at)
         VALUES (12, 1, 'Veteran', 'veteran', 1, 2, 3, 1, 2);
         INSERT INTO rankings_state VALUES (1, 3, 7);
         INSERT INTO ranking_entries VALUES (1, 3, 0, 1, 12, 'Veteran', 1, 0, 23, 0);",
    ).expect("seed 010 data");

    let clock = Arc::new(ManualClock::new(9));
    let db = SqliteStorage::open_unmigrated(&path, StorageConfig::default(), clock).expect("open");
    assert_eq!(db.schema_version().expect("schema"), 10);
    let migrated = db.migrate().expect("upgrade 010");
    assert_eq!(
        (migrated.from_version, migrated.to_version, migrated.applied),
        (
            10,
            LATEST_SCHEMA_VERSION,
            MIGRATIONS
                .iter()
                .filter(|m| m.version > 10)
                .map(|m| m.version)
                .collect()
        )
    );
    let id = CharId(12);
    let request = WorldRequest::NameHistory(1, NameSubject::Character(id), 20);
    assert!(matches!(db.world_request(&request).expect("empty history"),
        WorldResponse::NameHistory(records) if records.is_empty()));
    assert_eq!(
        db.load_character(id).expect("load").expect("character").name,
        "Veteran"
    );
    let score: i64 = conn
        .query_row(
            "SELECT score FROM ranking_entries WHERE world = 1 AND ranking = 3",
            [],
            |row| row.get(0),
        )
        .expect("old ranking data");
    assert_eq!(score, 23);
    db.rename_character(id, "NewVeteran")
        .expect("first rename after migration");
    assert!(matches!(db.world_request(&request).expect("new history"),
        WorldResponse::NameHistory(records) if matches!(records.as_slice(), [entry]
            if entry.old_name == "Veteran" && entry.new_name == "NewVeteran"
                && entry.time == 9 && entry.source == NameSource::Administrator)));
}

#[test]
#[allow(clippy::unwrap_used)]
fn t_fms_02_serial_record_moves_between_trade_storage_and_mail_and_survives_reopen() {
    use cs_storage::social::{HoldingsChange, Letter, LetterKind, MailSend, Request, Response};
    use cs_storage::world::{WorldRequest, WorldResponse};
    use cs_storage::{
        FamiliarRecord, FamiliarWrite, InventorySlot, ItemHoldings, ItemInstance, ItemPlace,
        ItemServiceEffects, ItemTransfer, StorageOwner,
    };

    let dir = test_dir();
    let path = dir.path().join("familiars.sqlite");
    let clock = Arc::new(ManualClock::new(10));
    let db = SqliteStorage::open(&path, StorageConfig::default(), clock.clone()).unwrap();
    let account = db
        .create_account("FamiliarOwners", &fast_hash("password123"))
        .unwrap();
    let a = db
        .create_character(&sample_character(account.id, 1, 0, "Keeper"))
        .unwrap()
        .id;
    let b = db
        .create_character(&sample_character(account.id, 1, 1, "Receiver"))
        .unwrap()
        .id;
    let item = ItemInstance {
        serial: u64::MAX - 1,
        item: 11,
        count: 1,
        durability: 1,
        state: 0,
        expires: None,
        props: Vec::new(),
    };
    let slot = |area, item| InventorySlot {
        place: ItemPlace { area, index: 0 },
        item,
    };
    let holdings = |revision, slots| ItemHoldings {
        revision,
        slots,
        money: 250,
    };
    let transfer = |characters, storage| ItemTransfer {
        characters,
        storage,
        log: vec![],
        quests: Default::default(),
    };
    let mut record = FamiliarRecord {
        serial: item.serial,
        kind: 4,
        name: "Swift".into(),
        name_key: "swift".into(),
        level: 3,
        experience: u64::MAX - 9,
        satiety: 5825,
        hp: 51,
        mp: 29,
        stance: Some("protect".into()),
        holder: Some(a),
        created_at: 10,
        died_at: None,
        summon_at_login: false,
        has_contents: false,
    };
    db.commit_item_service(
        &transfer(vec![(a, holdings(0, vec![slot(1, item.clone())]))], None),
        &ItemServiceEffects {
            familiar: Some(FamiliarWrite {
                record: record.clone(),
                unique_name: true,
                places: None,
            }),
            stats: None,
            enrolment: None,
            placement: None,
        },
    )
    .unwrap();
    assert_eq!(db.load_familiars(a).unwrap(), [record.clone()]);
    db.commit_item_transfer(&transfer(
        vec![
            (a, holdings(1, vec![])),
            (b, holdings(0, vec![slot(1, item.clone())])),
        ],
        None,
    ))
    .unwrap();
    record.holder = Some(b);
    assert!(db.load_familiars(a).unwrap().is_empty());
    assert_eq!(db.load_familiars(b).unwrap(), [record.clone()]);
    let owner = StorageOwner::Character(b);
    db.commit_item_transfer(&transfer(
        vec![(b, holdings(1, vec![]))],
        Some((owner, holdings(0, vec![slot(3, item.clone())]))),
    ))
    .unwrap();
    assert_eq!(db.load_familiars(b).unwrap(), [record.clone()]);
    db.commit_item_transfer(&transfer(
        vec![(b, holdings(2, vec![slot(1, item.clone())]))],
        Some((owner, holdings(1, vec![]))),
    ))
    .unwrap();
    let letter = Letter {
        id: 0,
        receiver: a,
        sender: Some(b),
        sender_name: "Receiver".into(),
        kind: LetterKind::Player,
        subject: "Swift".into(),
        text: "Take care".into(),
        money: 0,
        item: Some(item.clone()),
        sent: 10,
        read: false,
        expires: 80,
    };
    let request = |request| WorldRequest::Social(Box::new(request));
    let response = db
        .world_request(&request(Request::Send(MailSend {
            letter,
            world: 1,
            capacity: 10,
            system_over_capacity: false,
            blocks_max: 0,
            daily_max: 20,
            payment: Some(HoldingsChange {
                owner: b,
                holdings: holdings(3, vec![]),
                log: vec![],
            }),
        })))
        .unwrap();
    let WorldResponse::Social(Response::Sent(letter, _, _)) = response else {
        panic!("letter not sent")
    };
    record.holder = Some(a);
    assert_eq!(db.load_familiars(a).unwrap(), [record.clone()]);
    drop(db);
    let db = SqliteStorage::open(&path, StorageConfig::default(), clock).unwrap();
    assert_eq!(db.load_familiars(a).unwrap(), [record.clone()]);
    let WorldResponse::Social(Response::Letter(expected)) =
        db.world_request(&request(Request::Letter(a, letter))).unwrap()
    else {
        panic!("letter missing after restart")
    };
    let received = db
        .world_request(&request(Request::Take {
            id: letter,
            expected,
            change: HoldingsChange {
                owner: a,
                holdings: holdings(2, vec![slot(1, item.clone())]),
                log: vec![],
            },
            delete_when_empty: false,
        }))
        .unwrap();
    assert!(matches!(received, WorldResponse::Social(Response::Taken { .. })));
    let supply = slot(
        5,
        ItemInstance {
            serial: 31,
            item: 15,
            ..item
        },
    );
    db.write_familiar(&FamiliarWrite {
        record,
        unique_name: false,
        places: Some(vec![supply.clone()]),
    })
    .unwrap();
    assert_eq!(db.load_familiar_places(supply.item.serial, 5).unwrap(), []);
    assert_eq!(db.load_familiar_places(u64::MAX - 1, 5).unwrap(), [supply]);
    db.commit_item_service(
        &transfer(vec![(a, holdings(3, vec![]))], None),
        &ItemServiceEffects::default(),
    )
    .unwrap();
    assert!(db.load_familiars(a).unwrap().is_empty());
    assert!(db.load_familiar_places(u64::MAX - 1, 5).unwrap().is_empty());
}

#[test]
#[allow(clippy::unwrap_used)]
fn migration_016_familiars_upgrades_schema_015() {
    let dir = test_dir();
    let path = dir.path().join("before-familiars.sqlite");
    let conn = raw_open(&path).unwrap();
    conn.execute_batch("CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);").unwrap();
    for migration in MIGRATIONS.iter().filter(|m| m.version < 16) {
        conn.execute_batch(migration.sql).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations VALUES (?1, ?2, 0)",
            rusqlite::params![migration.version, migration.name],
        )
        .unwrap();
    }
    conn.pragma_update(None, "user_version", 15).unwrap();
    conn.execute_batch(
        "INSERT INTO characters (id, name, name_folded, world, nation, race, class, hp, created_at, last_saved_at)
         VALUES (12, 'Keeper', 'keeper', 1, 1, 2, 3, 17, 1, 2);
         INSERT INTO inventory (character, area, \"index\", serial, item, count, durability, state, props)
         VALUES (12, 1, 0, 2, 15, 1, 5, 0, X'5B5D');",
    ).unwrap();
    drop(conn);
    let store =
        SqliteStorage::open_unmigrated(&path, StorageConfig::default(), Arc::new(ManualClock::new(3)))
            .unwrap();
    let migrated = store.migrate().unwrap();
    assert_eq!(
        (migrated.from_version, migrated.to_version, migrated.applied),
        (
            15,
            LATEST_SCHEMA_VERSION,
            (16..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>()
        )
    );
    assert_eq!(
        store.load_character(CharId(12)).unwrap().unwrap().state.inventory[0]
            .item
            .serial,
        2
    );
    assert!(store.load_familiars(CharId(12)).unwrap().is_empty());
}

#[test]
fn war_130_migrations_upgrade_moderation_with_rulers_and_castles() {
    let dir = test_dir();
    let path = dir.path().join("before-rulers.sqlite");
    let conn = raw_open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
    )
    .unwrap();
    for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 17) {
        conn.execute_batch(migration.sql).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations VALUES (?1, ?2, 0)",
            rusqlite::params![migration.version, migration.name],
        )
        .unwrap();
    }
    conn.pragma_update(None, "user_version", 17).unwrap();
    conn.execute_batch(
        "INSERT INTO characters (id, name, name_folded, world, nation, race, class, hp, created_at, last_saved_at)
         VALUES (12, 'Reporter', 'reporter', 1, 1, 2, 3, 17, 1, 2),
                (13, 'Target', 'target', 1, 1, 2, 3, 17, 1, 2);
         INSERT INTO reports (world, target, reporter, charge, filed) VALUES (1, 13, 12, 'Example', 10);",
    )
    .unwrap();

    let storage =
        SqliteStorage::open_unmigrated(&path, StorageConfig::default(), Arc::new(ManualClock::new(20)))
            .unwrap();
    let migrated = storage.migrate().unwrap();
    assert_eq!(
        (migrated.from_version, migrated.to_version, migrated.applied),
        (
            17,
            LATEST_SCHEMA_VERSION,
            (18..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>()
        )
    );
    assert!(storage.migrate().unwrap().applied.is_empty());
    let migrations = conn
        .prepare("SELECT name FROM schema_migrations WHERE version BETWEEN 17 AND 19 ORDER BY version")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(migrations, ["m12_moderation", "m12_rulers", "castles"]);
    assert!(storage.castles(1).unwrap().is_empty());
    let charge: String = conn
        .query_row("SELECT charge FROM reports WHERE id = 1", [], |row| row.get(0))
        .unwrap();
    assert_eq!(charge, "Example");
    let state = storage
        .world_request(&cs_storage::world::WorldRequest::Rulers(
            cs_storage::rulers::Request::Load(1),
        ))
        .unwrap();
    assert!(
        matches!(state, cs_storage::world::WorldResponse::Rulers(state) if state.nations.is_empty() && state.maps.is_empty())
    );
}

/// CSS-157 and IXS-045: a sealed chief's clan departure commits in the seal's transaction, or not
/// at all, and storage never commits a sealed character as a chief or member.
#[test]
fn css_157_seal_commits_the_chief_departure_atomically() {
    use cs_storage::{
        InventorySlot, ItemHoldings, ItemInstance, ItemPlace, ItemTransfer,
        clans::{self as db_clans, Change as ClanChange, Disband, Pending, PendingKind},
        seals::{Action, Change},
        world::{WorldRequest, WorldResponse},
    };

    let dir = test_dir();
    let path = dir.path().join("chief-seal.sqlite");
    let db = SqliteStorage::open_default(&path).unwrap();
    let account = db.create_account("Sealer", &fast_hash("password123")).unwrap().id;
    let peers = db.create_account("Peers", &fast_hash("password123")).unwrap().id;
    let owner = db
        .create_character(&sample_character(account, 1, 0, "Owner"))
        .unwrap()
        .id;
    let chief = db
        .create_character(&sample_character(account, 1, 1, "Chief"))
        .unwrap()
        .id;
    let second = db
        .create_character(&sample_character(account, 1, 2, "Second"))
        .unwrap()
        .id;
    let member = db
        .create_character(&sample_character(peers, 1, 0, "Member"))
        .unwrap()
        .id;
    let row = |character, clan, duty| db_clans::Member {
        character,
        clan,
        name: String::new(),
        level: 1,
        class: 3,
        duty,
        joined: 1,
        donated: 0,
        last_online: 1,
        note: String::new(),
    };
    let found = |chief: CharId, name: &str, others: &[CharId]| {
        let mut clan = db_clans::Clan::new(1, name.into(), chief, 1, 5, 1);
        let WorldResponse::Clan(db_clans::Response::Created(id)) = db
            .world_request(&WorldRequest::Clan(Box::new(db_clans::Request::Create {
                world: 1,
                clan: clan.clone(),
                chief: row(chief, 0, 1),
                payment: None,
            })))
            .unwrap()
        else {
            unreachable!("clan creation failed")
        };
        clan.id = id;
        let mut change = ClanChange {
            clan: clan.clone(),
            upsert: others.iter().map(|&peer| row(peer, id, 2)).collect(),
            remove: Vec::new(),
            pending: Vec::new(),
            disband: None,
            conflict_end: None,
            alliances: Vec::new(),
        };
        db.world_request(&WorldRequest::Clan(Box::new(db_clans::Request::Change {
            actor: None,
            change: change.clone(),
        })))
        .unwrap();
        change.upsert.clear();
        change
    };
    let blue = found(chief, "Blue", &[member]);
    let gold = found(second, "Gold", &[]);
    let conn = raw_open(&path).unwrap();
    let clan_state = |clan: u32| -> (i64, i64, Option<i64>) {
        conn.query_row(
            "SELECT chief, (SELECT count(*) FROM clan_members WHERE clan = ?1), disbanded
             FROM clans WHERE id = ?1",
            [clan],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
    };
    let raw = |id: CharId| i64::try_from(id.0).unwrap();
    let sealed = |id: CharId| -> bool {
        conn.query_row(
            "SELECT sealed_in IS NOT NULL FROM characters WHERE id = ?",
            [raw(id)],
            |row| row.get(0),
        )
        .unwrap()
    };
    let slot = |serial| InventorySlot {
        place: ItemPlace { area: 1, index: 0 },
        item: ItemInstance {
            serial,
            item: 202,
            count: 1,
            durability: 7,
            state: 0,
            expires: None,
            props: Vec::new(),
        },
    };
    let make = |serial, revision| ItemTransfer {
        characters: vec![(
            owner,
            ItemHoldings {
                slots: vec![slot(serial)],
                money: 0,
                revision,
            },
        )],
        storage: None,
        log: Vec::new(),
        quests: Default::default(),
    };
    let seal = |character: CharId, name: &str, serial, departure: Option<ClanChange>| Change {
        account,
        world: 1,
        character,
        serial,
        action: Action::Seal {
            name: name.into(),
            enrolment: None,
            departure: departure.map(Box::new),
        },
    };

    // Without a planned departure a chief is never sealed.
    assert!(
        db.commit_item_seal(&make(70, 0), &seal(chief, "Chief", 70, None))
            .is_err()
    );
    assert!(!sealed(chief));
    assert_eq!(clan_state(blue.clan.id), (raw(chief), 2, None));

    // A plan that keeps the sealed character as chief, or does not remove it, is refused.
    let mut transfer = blue.clone();
    transfer.remove.push(chief);
    assert!(
        db.commit_item_seal(&make(70, 0), &seal(chief, "Chief", 70, Some(transfer.clone())))
            .is_err()
    );
    let mut kept = blue.clone();
    kept.clan.chief = member;
    kept.upsert.push(row(member, blue.clan.id, 1));
    assert!(
        db.commit_item_seal(&make(70, 0), &seal(chief, "Chief", 70, Some(kept)))
            .is_err()
    );
    assert_eq!(clan_state(blue.clan.id), (raw(chief), 2, None));

    // The transfer and the seal roll back together.
    transfer.clan.chief = member;
    transfer.upsert.push(row(member, blue.clan.id, 1));
    transfer.pending.push(Pending {
        id: 0,
        character: member,
        kind: PendingKind::Chief,
        clan_name: "Blue".into(),
        time: 5,
    });
    conn.execute_batch(
        "CREATE TRIGGER fail_seal BEFORE INSERT ON sealed_items
             BEGIN SELECT RAISE(ABORT, 'synthetic seal failure'); END;",
    )
    .unwrap();
    assert!(
        db.commit_item_seal(&make(70, 0), &seal(chief, "Chief", 70, Some(transfer.clone())))
            .is_err()
    );
    assert!(!sealed(chief));
    assert_eq!(clan_state(blue.clan.id), (raw(chief), 2, None));
    conn.execute_batch("DROP TRIGGER fail_seal").unwrap();

    db.commit_item_seal(&make(70, 0), &seal(chief, "Chief", 70, Some(transfer)))
        .unwrap();
    assert!(sealed(chief));
    assert_eq!(clan_state(blue.clan.id), (raw(member), 1, None));
    let pending: Vec<(i64, String)> = conn
        .prepare("SELECT character, kind FROM social_pending ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(pending, [(raw(member), "clan_chief".to_owned())]);

    // A disbanding departure removes every membership and holds the name with the seal.
    let mut disband = gold.clone();
    disband.remove.push(second);
    disband.disband = Some(Disband {
        time: 9,
        hold_until: 99,
    });
    db.commit_item_seal(&make(71, 1), &seal(second, "Second", 71, Some(disband)))
        .unwrap();
    assert!(sealed(second));
    assert_eq!(clan_state(gold.clan.id), (raw(second), 0, Some(9)));
}

// WAR-062 and ARCH-093: 012 upgrades a schema-11 database, keeping characters and their war standing,
// and starts every character's points month unset.
#[test]
fn war_062_migration_012_upgrades_existing_schema_11_data() {
    let dir = test_dir();
    let path = dir.path().join("upgrade-011.sqlite");
    let conn = raw_open(&path).expect("open 011");
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
    )
    .expect("migration metadata");
    for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 11) {
        conn.execute_batch(migration.sql).expect("historical migration");
        conn.execute(
            "INSERT INTO schema_migrations VALUES (?, ?, 0)",
            rusqlite::params![migration.version, migration.name],
        )
        .expect("stamp migration");
    }
    conn.pragma_update(None, "user_version", 11).expect("stamp 011");
    conn.execute_batch(
        "INSERT INTO characters (id, world, name, name_folded, nation, race, class, created_at, last_saved_at,
                                 points, points_month)
         VALUES (21, 1, 'Standing', 'standing', 1, 2, 3, 1, 2, 40, 7);",
    )
    .expect("seed 011 data");

    let clock = Arc::new(ManualClock::new(9));
    let db = SqliteStorage::open_unmigrated(&path, StorageConfig::default(), clock).expect("open");
    assert_eq!(db.schema_version().expect("schema"), 11);
    let migrated = db.migrate().expect("upgrade 011");
    assert_eq!(
        (migrated.from_version, migrated.to_version, migrated.applied),
        (
            11,
            LATEST_SCHEMA_VERSION,
            MIGRATIONS
                .iter()
                .filter(|migration| migration.version > 11)
                .map(|migration| migration.version)
                .collect::<Vec<_>>()
        )
    );
    let character = db.load_character(CharId(21)).expect("load").expect("character");
    assert_eq!(character.name, "Standing");
    assert_eq!(character.state.standing.points, 40);
    assert_eq!(character.state.standing.points_month, 7);
    let period: i64 = conn
        .query_row(
            "SELECT points_month_period FROM characters WHERE id = 21",
            [],
            |row| row.get(0),
        )
        .expect("new column");
    assert_eq!(period, 0);
    assert!(db.migrate().expect("again").applied.is_empty());
}

#[tokio::test]
async fn war_082_battle_returns_round_trip_and_acknowledgement() {
    use cs_storage::BattleReturn;

    let db = SqliteStorage::open_in_memory_default().expect("open");
    let account = db
        .create_account("Returns", &fast_hash("password"))
        .expect("account");
    let create = |world, slot, name| {
        db.create_character(&sample_character(account.id, world, slot, name))
            .expect("character")
            .id
    };
    let first = BattleReturn {
        character: create(1, 0, "First"),
        conflict: 17,
        arena_zone: 2,
        origin_zone: 1,
        position: [4.25, -1.0, 3.5],
        heading: 0.75,
    };
    let second = BattleReturn {
        character: create(1, 1, "Second"),
        ..first
    };
    let other = BattleReturn {
        character: create(2, 0, "Other"),
        ..first
    };
    let extra = BattleReturn {
        character: create(1, 2, "Extra"),
        ..first
    };
    let (storage, worker) = spawn_storage_task(db, StorageTaskConfig::default()).expect("storage task");
    storage
        .store_battle_returns(1, vec![first, second])
        .expect("enqueue first batch")
        .await
        .expect("store first batch");
    storage
        .store_battle_returns(2, vec![other])
        .expect("enqueue other world")
        .await
        .expect("store other world");
    assert!(
        storage
            .store_battle_returns(1, vec![extra, first])
            .expect("enqueue duplicate batch")
            .await
            .is_err()
    );
    let load = async |world| {
        storage
            .load_battle_returns(world)
            .expect("enqueue load")
            .await
            .expect("load returns")
    };
    let remove = async |conflict| {
        storage
            .remove_battle_return(1, first.character, conflict)
            .expect("enqueue remove")
            .await
            .expect("remove return");
    };
    assert_eq!(load(1).await, [first, second]);
    remove(first.conflict + 1).await;
    assert_eq!(load(1).await, [first, second]);
    for _ in 0..2 {
        remove(first.conflict).await;
    }
    assert_eq!(load(1).await, [second]);
    assert_eq!(load(2).await, [other]);
    drop(storage);
    worker.join().expect("join storage task");
}

#[test]
fn war_082_migration_015_upgrades_existing_schema_13_data() {
    let dir = test_dir();
    let path = dir.path().join("upgrade-013.sqlite");
    let conn = raw_open(&path).expect("open 013");
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
    )
    .expect("migration metadata");
    for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 13) {
        conn.execute_batch(migration.sql).expect("historical migration");
        conn.execute(
            "INSERT INTO schema_migrations VALUES (?, ?, 0)",
            rusqlite::params![migration.version, migration.name],
        )
        .expect("stamp migration");
    }
    conn.pragma_update(None, "user_version", 13).expect("stamp 013");
    conn.execute_batch(
        "INSERT INTO characters (id, world, name, name_folded, nation, race, class, created_at, last_saved_at)
         VALUES (21, 1, 'Veteran', 'veteran', 1, 2, 3, 1, 2);",
    )
    .expect("seed 013 data");

    let db = SqliteStorage::open_unmigrated(&path, StorageConfig::default(), Arc::new(ManualClock::new(9)))
        .expect("open unmigrated");
    assert_eq!(db.schema_version().expect("schema"), 13);
    let migrated = db.migrate().expect("upgrade 013");
    assert_eq!(migrated.from_version, 13);
    assert_eq!(migrated.to_version, LATEST_SCHEMA_VERSION);
    assert_eq!(
        migrated.applied,
        MIGRATIONS
            .iter()
            .filter(|migration| migration.version > 13)
            .map(|migration| migration.version)
            .collect::<Vec<_>>()
    );
    assert!(migrated.applied.contains(&15));
    assert_eq!(
        db.load_character(CharId(21))
            .expect("load")
            .expect("character")
            .name,
        "Veteran"
    );
    assert!(db.load_battle_returns(1).expect("load returns").is_empty());
    assert!(db.migrate().expect("again").applied.is_empty());
}

// T-CSS-07, WAR-074. A stale standing value refuses the entire donation even at the same revision.
#[test]
fn t_css_07_stale_national_points_donation_rolls_back() {
    use cs_storage::clans::{Change, Clan, CounterChange, CounterWrite, Member, Request, Response};
    use cs_storage::world::{WorldRequest, WorldResponse};

    let db = SqliteStorage::open_in_memory_default().unwrap();
    let account = db.create_account("Counter", &fast_hash("password")).unwrap();
    let mut new_character = sample_character(account.id, 1, 0, "Counter");
    new_character.state.standing.points = 30;
    new_character.state.standing.points_month = 17;
    let id = db.create_character(&new_character).unwrap().id;
    db.save_character_state(id, &new_character.state).unwrap();
    let mut clan = Clan::new(1, "Clan".into(), id, 1, 1, 0);
    let mut member = Member {
        character: id,
        clan: 0,
        name: new_character.name,
        level: 1,
        class: 3,
        duty: 1,
        joined: 0,
        donated: 0,
        last_online: 0,
        note: String::new(),
    };
    let request = |request| db.world_request(&WorldRequest::Clan(Box::new(request)));
    let WorldResponse::Clan(Response::Created(clan_id)) = request(Request::Create {
        world: 1,
        clan: clan.clone(),
        chief: member.clone(),
        payment: None,
    })
    .unwrap() else {
        panic!("could not create clan")
    };
    clan.id = clan_id;
    member.clan = clan_id;
    clan.points = 8;
    member.donated = 8;
    let change = Change {
        clan,
        upsert: vec![member],
        remove: Vec::new(),
        pending: Vec::new(),
        disband: None,
        conflict_end: None,
        alliances: Vec::new(),
    };
    let write = |before, after| Request::Donate {
        counter: CounterWrite {
            character: id,
            revision: 0,
            change: CounterChange::NationalPoints { before, after },
            pending: None,
        },
        change: change.clone(),
    };
    assert!(request(write(40, 32)).is_err());
    let state = db.load_character(id).unwrap().unwrap().state;
    assert_eq!(state.standing.points, 30);
    assert_eq!(state.standing.points_month, 17);
    assert_eq!(state.item_revision, 0);
    let WorldResponse::Clan(Response::Snapshot { clans, members, .. }) = request(Request::Load(1)).unwrap()
    else {
        panic!("could not load clan")
    };
    assert_eq!(clans[0].points, 0);
    assert_eq!(members[0].donated, 0);

    assert!(matches!(
        request(write(30, 22)),
        Ok(WorldResponse::Clan(Response::Changed(_)))
    ));
    let state = db.load_character(id).unwrap().unwrap().state;
    assert_eq!((state.standing.points, state.standing.points_month), (22, 17));
    assert_eq!(state.item_revision, 1);
}

// NQS-047 (Q-1498): an event commit stores the run's national points (WAR-042) and their clan share
// (WAR-074) in its own transaction; a refused part leaves all of it, and a later monthly reset is kept.
#[test]
fn q_1498_event_commit_stores_standing_and_clan_share_in_one_transaction() {
    use std::collections::BTreeMap;

    use cs_storage::{
        EventCommit,
        clans::{self as db_clans, Change as ClanChange},
        world::{WorldRequest, WorldResponse},
    };

    let dir = test_dir();
    let path = dir.path().join("event-standing.sqlite");
    let db = SqliteStorage::open_default(&path).unwrap();
    let account = db
        .create_account("Patriot", &fast_hash("password123"))
        .unwrap()
        .id;
    let character = db
        .create_character(&sample_character(account, 1, 0, "Patriot"))
        .unwrap();
    let id = character.id;
    let member = db_clans::Member {
        character: id,
        clan: 0,
        name: String::new(),
        level: 1,
        class: 3,
        duty: 1,
        joined: 1,
        donated: 0,
        last_online: 1,
        note: String::new(),
    };
    let mut clan = db_clans::Clan::new(1, "Blue".into(), id, 1, 5, 1);
    let WorldResponse::Clan(db_clans::Response::Created(clan_id)) = db
        .world_request(&WorldRequest::Clan(Box::new(db_clans::Request::Create {
            world: 1,
            clan: clan.clone(),
            chief: member.clone(),
            payment: None,
        })))
        .unwrap()
    else {
        unreachable!("clan creation failed")
    };
    clan.id = clan_id;
    let share = |points: u64| {
        let mut clan = clan.clone();
        clan.points = points;
        Box::new(ClanChange {
            clan,
            upsert: vec![db_clans::Member {
                clan: clan_id,
                donated: points,
                ..member.clone()
            }],
            remove: Vec::new(),
            pending: Vec::new(),
            disband: None,
            conflict_end: None,
            alliances: Vec::new(),
        })
    };
    let commit = |state: &CharacterState, clan_change| EventCommit {
        character: id,
        world: 1,
        class: character.class,
        state: state.clone(),
        item_log: Vec::new(),
        script_log: Vec::new(),
        world_vars: BTreeMap::new(),
        log_days: 90,
        clan_change,
    };
    let conn = raw_open(&path).unwrap();
    let stored = || -> (i64, i64, i32, u64, u64, i64) {
        conn.query_row(
            "SELECT c.points, c.points_month, c.points_month_period, g.points, m.donated, c.item_revision
             FROM characters c JOIN clan_members m ON m.character = c.id JOIN clans g ON g.id = m.clan
             WHERE c.id = ?1",
            [i64::try_from(id.0).unwrap()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    u64::from_be_bytes(row.get(3)?),
                    u64::from_be_bytes(row.get(4)?),
                    row.get(5)?,
                ))
            },
        )
        .unwrap()
    };
    let mut state = character.state.clone();
    state.standing.points = 20;
    state.standing.points_month = 30;
    state.standing.month_period = 5;
    db.commit_event(&commit(&state, Some(share(10)))).unwrap();
    assert_eq!(stored(), (20, 30, 5, 10, 10, 1));

    // The clan write is refused inside the event transaction: nothing of the commit is stored.
    conn.execute_batch(
        "CREATE TRIGGER refuse_clan_points BEFORE UPDATE OF points ON clans
         BEGIN SELECT RAISE(ABORT, 'test clan write failure'); END;",
    )
    .unwrap();
    state.item_revision = 1;
    let mut refused = state.clone();
    refused.standing.points = 40;
    refused.standing.points_month = 60;
    assert!(db.commit_event(&commit(&refused, Some(share(20)))).is_err());
    assert_eq!(stored(), (20, 30, 5, 10, 10, 1));
    conn.execute_batch("DROP TRIGGER refuse_clan_points").unwrap();

    // A monthly reset written after the run started (it does not advance the revision) is kept.
    conn.execute(
        "UPDATE characters SET points_month_period = 6, points_month = 0 WHERE id = ?1",
        [i64::try_from(id.0).unwrap()],
    )
    .unwrap();
    state.standing.points = 25;
    state.standing.points_month = 35;
    db.commit_event(&commit(&state, None)).unwrap();
    assert_eq!(stored(), (25, 0, 6, 10, 10, 2));
    let loaded = db.load_character(id).unwrap().unwrap().state.standing;
    assert_eq!(
        (loaded.points, loaded.points_month, loaded.month_period),
        (25, 0, 6)
    );
}

/// ACC-008: migration 20 gives existing accounts an empty last login address, and a recorded
/// login fills it.
#[test]
#[allow(clippy::unwrap_used)]
fn acc_008_upgrade_019_keeps_accounts_and_records_the_login_address() {
    let dir = test_dir();
    let path = dir.path().join("upgrade-019.sqlite");
    let conn = raw_open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
    )
    .unwrap();
    for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 19) {
        conn.execute_batch(migration.sql).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations VALUES (?1, ?2, 0)",
            rusqlite::params![migration.version, migration.name],
        )
        .unwrap();
    }
    conn.pragma_update(None, "user_version", 19).unwrap();
    conn.execute(
        "INSERT INTO accounts (id, name, name_folded, password_hash, created_at, last_login_at)
         VALUES (5, 'Veteran', 'veteran', ?1, 1, 2)",
        rusqlite::params![fast_hash("password123").as_phc()],
    )
    .unwrap();
    let storage =
        SqliteStorage::open_unmigrated(&path, StorageConfig::default(), Arc::new(ManualClock::new(30)))
            .unwrap();
    let report = storage.migrate().unwrap();
    assert_eq!(report.applied, (20..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
    let account = storage.get_account_by_name("Veteran").unwrap().unwrap();
    assert_eq!((account.last_login_at, account.last_login_ip), (Some(2), None));
    let address: std::net::IpAddr = "198.51.100.4".parse().unwrap();
    assert_eq!(storage.record_last_login(account.id, address).unwrap(), 30);
    let account = storage.get_account_by_name("Veteran").unwrap().unwrap();
    assert_eq!(
        (account.last_login_at, account.last_login_ip),
        (Some(30), Some(address))
    );
    let listed = storage.list_accounts().unwrap();
    assert_eq!(listed[0].last_login_ip, Some(address));
}

/// CSS-045: a character keeps at most 32 pending clan entries, the oldest evicted, and another
/// character's entries are kept apart. (The million-clan count limit of CSS-013 fills a world in
/// `storage_heavy::css_013_clan_count_and_pending_entry_limits`.)
#[test]
fn css_045_a_character_keeps_its_newest_32_pending_entries() {
    use cs_storage::clans::{Change, Clan, Member, Pending, PendingKind, Request, Response};
    use cs_storage::world::{WorldRequest, WorldResponse};

    let db = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(ManualClock::new(1))).unwrap();
    let account = db
        .create_account("Pending", &fast_hash("password123"))
        .unwrap()
        .id;
    let ids: Vec<CharId> = ["Chief", "Second", "Third"]
        .iter()
        .enumerate()
        .map(|(slot, name)| {
            db.create_character(&sample_character(account, 1, slot as u8, name))
                .unwrap()
                .id
        })
        .collect();
    let WorldResponse::Clan(Response::Created(id)) = db
        .world_request(&WorldRequest::Clan(Box::new(Request::Create {
            world: 1,
            clan: Clan::new(1, "Keepers".into(), ids[0], 1, 5, 1),
            chief: Member {
                character: ids[0],
                clan: 0,
                name: String::new(),
                level: 1,
                class: 3,
                duty: 1,
                joined: 1,
                donated: 0,
                last_online: 1,
                note: String::new(),
            },
            payment: None,
        })))
        .unwrap()
    else {
        panic!("the clan is created")
    };
    let mut clan = Clan::new(1, "Keepers".into(), ids[0], 1, 5, 1);
    clan.id = id;
    let entry = |character, time| Pending {
        id: 0,
        character,
        kind: PendingKind::Removed,
        clan_name: format!("t{time}"),
        time,
    };
    let mut pending: Vec<_> = (1..=34).map(|time| entry(ids[1], time)).collect();
    pending.push(entry(ids[2], 1));
    let WorldResponse::Clan(response) = db
        .world_request(&WorldRequest::Clan(Box::new(Request::Change {
            actor: None,
            change: Change {
                clan,
                upsert: Vec::new(),
                remove: Vec::new(),
                pending,
                disband: None,
                conflict_end: None,
                alliances: Vec::new(),
            },
        })))
        .unwrap()
    else {
        unreachable!("not a clan response")
    };
    assert!(matches!(response, Response::Changed(_)));
    let stored = |character: CharId| {
        let WorldResponse::Clan(Response::Pending(entries)) = db
            .world_request(&WorldRequest::Clan(Box::new(Request::Pending(character))))
            .unwrap()
        else {
            panic!("pending entries not read")
        };
        entries.iter().map(|entry| entry.time).collect::<Vec<_>>()
    };
    assert_eq!(stored(ids[1]), (3..=34).collect::<Vec<_>>());
    assert_eq!(stored(ids[2]), [1]);
    assert!(stored(ids[0]).is_empty());
}

/// A storage task config whose failed writes are retried at once, so a test waits on the order
/// of requests, never on a clock.
fn immediate_retries(max_write_retries: u32) -> StorageTaskConfig {
    StorageTaskConfig {
        queue_capacity: 32,
        max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
        max_write_retries,
        initial_retry_backoff: Duration::ZERO,
        max_retry_backoff: Duration::ZERO,
    }
}

/// SRV-011 and ARCH-091, on the request order alone (the backoff timing is in
/// `storage_task_timing`): a write that fails and is retried keeps its place ahead of later
/// writes and reads of its key, and a character list waits behind the account's retrying
/// character saves, so neither an older write nor a stale read wins.
#[test]
fn srv_011_a_retried_write_keeps_its_place_ahead_of_its_keys_later_requests() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));

    // One key: v1 fails once and is retried; v2 and the read wait behind it.
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).expect("open");
    let (mut faulty, attempts) = FaultyStorage::new(sqlite, 1, true);
    faulty.fail_key = Some("k".to_owned());
    let (handle, worker) = spawn_storage_task(faulty, immediate_retries(3)).expect("spawn");
    let first = handle.kv_set("k", "v1").expect("enqueue v1");
    let second = handle.kv_set("k", "v2").expect("enqueue v2");
    let read = handle.kv_get("k").expect("enqueue read");
    handle
        .kv_set("other", "o")
        .expect("enqueue other")
        .recv_blocking()
        .expect("other key written");
    first.recv_blocking().expect("v1 retried");
    second.recv_blocking().expect("v2 written");
    assert_eq!(read.recv_blocking().expect("read"), Some("v2".to_owned()));
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    drop(handle);
    worker.join().expect("join");

    // One account: its first save fails once; its list waits for both saves, another account's
    // list does not need to.
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).expect("open");
    let account = sqlite
        .create_account("Lister", &fast_hash("password123"))
        .expect("account");
    let other = sqlite
        .create_account("Bystander", &fast_hash("password123"))
        .expect("other");
    let hero = sqlite
        .create_character(&sample_character(account.id, 1, 0, "Saver"))
        .expect("hero");
    let second_hero = sqlite
        .create_character(&sample_character(account.id, 1, 1, "Second"))
        .expect("second hero");
    sqlite
        .create_character(&sample_character(other.id, 1, 0, "Watcher"))
        .expect("watcher");
    let (faulty, attempts) = FaultyStorage::new(sqlite, 1, true);
    let (handle, worker) = spawn_storage_task(faulty, immediate_retries(3)).expect("spawn");
    let state = |zone, level| CharacterState {
        zone,
        level,
        ..CharacterState::default()
    };
    let saves = [
        handle.save_character_state(hero.id, state(201, 10)).expect("s1"),
        handle.save_character_state(hero.id, state(202, 20)).expect("s2"),
        handle
            .save_character_state(second_hero.id, state(203, 30))
            .expect("s3"),
    ];
    let listed = handle.list_characters(account.id, 1).expect("enqueue list");
    let bystander = handle
        .list_characters(other.id, 1)
        .expect("enqueue other list")
        .recv_blocking()
        .expect("other list");
    assert_eq!(bystander.len(), 1);
    for save in saves {
        save.recv_blocking().expect("saved");
    }
    let listed = listed.recv_blocking().expect("list");
    assert_eq!(
        listed.iter().map(|c| (c.id, c.zone, c.level)).collect::<Vec<_>>(),
        [(hero.id, 202, 20), (second_hero.id, 203, 30)]
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 4);
    drop(handle);
    worker.join().expect("join");
}

/// SRV-011: a write still failing after `max_write_retries` retries is reported to its caller
/// with the last error, after exactly that many attempts, and a list waiting behind it is
/// answered; a non-retryable failure and a failed read are never retried.
#[test]
fn srv_011_an_exhausted_or_permanent_failure_is_reported_after_its_attempts() {
    let clock = Arc::new(ManualClock::new(1_700_000_000));
    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock.clone()).expect("open");
    let account = sqlite
        .create_account("Exhausted", &fast_hash("password123"))
        .expect("account");
    let hero = sqlite
        .create_character(&sample_character(account.id, 1, 0, "Unlucky"))
        .expect("hero");
    let (faulty, attempts) = FaultyStorage::new(sqlite, 10, true);
    let (handle, worker) = spawn_storage_task(faulty, immediate_retries(2)).expect("spawn");
    let save = handle
        .save_character_state(
            hero.id,
            CharacterState {
                zone: 9,
                level: 9,
                ..CharacterState::default()
            },
        )
        .expect("enqueue save");
    let listed = handle.list_characters(account.id, 1).expect("enqueue list");
    assert!(matches!(
        save.recv_blocking(),
        Err(ReplyError::Storage(StorageError::Backend { retryable: true, .. }))
    ));
    let listed = listed.recv_blocking().expect("list answered");
    assert_eq!((listed[0].zone, listed[0].level), (101, 1));
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    drop(handle);
    worker.join().expect("join");

    let sqlite = SqliteStorage::open_in_memory(StorageConfig::default(), clock).expect("open");
    let (faulty, attempts) = FaultyStorage::new(sqlite, 5, false);
    faulty.fail_reads.store(true, Ordering::SeqCst);
    let reads = faulty.read_attempts.clone();
    let (handle, worker) = spawn_storage_task(faulty, immediate_retries(3)).expect("spawn");
    assert!(matches!(
        handle.kv_set("k", "v").expect("enqueue").recv_blocking(),
        Err(ReplyError::Storage(StorageError::Backend {
            retryable: false,
            ..
        }))
    ));
    assert!(matches!(
        handle.kv_get("k").expect("enqueue").recv_blocking(),
        Err(ReplyError::Storage(StorageError::Backend { retryable: true, .. }))
    ));
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    drop(handle);
    worker.join().expect("join");
}
