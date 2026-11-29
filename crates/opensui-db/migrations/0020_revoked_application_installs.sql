-- An uninstalled request stays consumed after its application and Vault bindings go away.
CREATE TABLE revoked_application_installs (
    application_id TEXT PRIMARY KEY NOT NULL
) WITHOUT ROWID;

CREATE TRIGGER remember_revoked_application_install AFTER DELETE ON applications
WHEN OLD.id GLOB 'app_req_*'
BEGIN
    INSERT OR IGNORE INTO revoked_application_installs(application_id) VALUES (OLD.id);
END;

CREATE TRIGGER reject_revoked_application_install BEFORE INSERT ON applications
WHEN EXISTS (SELECT 1 FROM revoked_application_installs WHERE application_id = NEW.id)
BEGIN
    SELECT RAISE(ABORT, 'application install request conflicts with a previous uninstall');
END;
