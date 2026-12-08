-- ACC-008: the address of each account's most recent login, so that bans and GM-level
-- changes made while the account is offline are still logged with an IP address.
ALTER TABLE accounts ADD COLUMN last_login_ip TEXT;
