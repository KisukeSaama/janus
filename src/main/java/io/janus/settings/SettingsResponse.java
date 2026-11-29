package io.janus.settings;

import java.time.Instant;

public record SettingsResponse(int keyRotationDays, Instant updatedAt) {
    static SettingsResponse from(Settings settings) {
        return new SettingsResponse(settings.getKeyRotationDays(), settings.getUpdatedAt());
    }
}
