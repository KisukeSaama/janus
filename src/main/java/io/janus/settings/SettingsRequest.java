package io.janus.settings;

import jakarta.validation.constraints.Max;
import jakarta.validation.constraints.Min;

/**
 * Stated in full on every write, like every other record the console edits.
 *
 * @param keyRotationDays age past which an application's key is flagged for rotation; zero never flags
 */
public record SettingsRequest(@Min(0) @Max(3650) int keyRotationDays) {}
