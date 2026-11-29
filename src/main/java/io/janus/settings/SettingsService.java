package io.janus.settings;

import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

import io.janus.audit.AuditAction;
import io.janus.audit.AuditService;

/**
 * Deployment-wide settings an administrator changes from the console. Everybody reads them, since
 * they decide what the console tells everybody; who may write them is decided in SecurityConfig.
 */
@Service
public class SettingsService {
    private final SettingsRepository repository;
    private final AuditService audit;

    public SettingsService(SettingsRepository repository, AuditService audit) {
        this.repository = repository;
        this.audit = audit;
    }

    @Transactional(readOnly = true)
    public SettingsResponse current() {
        return SettingsResponse.from(load());
    }

    @Transactional
    public SettingsResponse update(SettingsRequest request) {
        var settings = load();
        settings.changeKeyRotationDays(request.keyRotationDays());
        audit.recordAdmin(AuditAction.SETTINGS_UPDATED, null, "keyRotationDays=" + request.keyRotationDays());
        return SettingsResponse.from(settings);
    }

    /** The migration writes the row, so its absence is a broken database rather than a missing record. */
    private Settings load() {
        return repository
                .findById(Settings.ID)
                .orElseThrow(() -> new IllegalStateException("The settings row is missing; migration V28 did not run"));
    }
}
