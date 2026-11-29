package io.janus.settings;

import java.time.Instant;

import jakarta.persistence.*;

/** The deployment's console-edited settings: one row, always present, written by the migration. */
@Entity
@Table(name = "settings")
public class Settings {
    static final short ID = 1;

    @Id
    private short id;

    @Column(name = "key_rotation_days", nullable = false)
    private int keyRotationDays;

    @Column(name = "updated_at", nullable = false)
    private Instant updatedAt;

    protected Settings() {}

    /** For tests and for nothing else: the row itself is only ever created by the migration. */
    Settings(int keyRotationDays) {
        this.id = ID;
        this.keyRotationDays = keyRotationDays;
        this.updatedAt = Instant.now();
    }

    public void changeKeyRotationDays(int keyRotationDays) {
        this.keyRotationDays = keyRotationDays;
        this.updatedAt = Instant.now();
    }

    public int getKeyRotationDays() {
        return keyRotationDays;
    }

    public Instant getUpdatedAt() {
        return updatedAt;
    }
}
