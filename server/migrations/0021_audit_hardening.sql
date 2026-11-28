-- Audit hardening: burnable attachment flag, 64-bit prekey IDs, and lookup/cleanup indexes.
ALTER TABLE attachments ADD COLUMN IF NOT EXISTS burnable BOOLEAN;
ALTER TABLE devices ALTER COLUMN signed_prekey_id TYPE BIGINT, ALTER COLUMN kyber_prekey_id TYPE BIGINT;
ALTER TABLE one_time_prekeys ALTER COLUMN key_id TYPE BIGINT;
CREATE INDEX IF NOT EXISTS idx_attachments_message_id ON attachments(message_id) WHERE message_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_attachments_owner_device_id ON attachments(owner_device_id);
CREATE INDEX IF NOT EXISTS idx_contacts_contact_id ON contacts(contact_id);
CREATE INDEX IF NOT EXISTS idx_device_events_message_id ON device_events(message_id) WHERE message_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_password_resets_email_created ON password_resets(email, created_at);
CREATE INDEX IF NOT EXISTS idx_sessions_family ON sessions(family);
CREATE INDEX IF NOT EXISTS idx_sessions_cleanup ON sessions(refresh_expires, revoked_at);
