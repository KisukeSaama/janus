package io.janus.settings;

import static org.mockito.ArgumentMatchers.*;
import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

import java.util.Optional;

import org.junit.jupiter.api.*;
import org.mockito.Mockito;
import org.springframework.test.web.servlet.MockMvc;
import org.springframework.test.web.servlet.setup.MockMvcBuilders;

import io.janus.audit.AuditAction;
import io.janus.audit.AuditService;
import io.janus.shared.ApiExceptionHandler;

class SettingsControllerTest {
    private final SettingsRepository repository = Mockito.mock(SettingsRepository.class);
    private final AuditService audit = Mockito.mock(AuditService.class);
    private final Settings row = new Settings(90);
    private MockMvc mvc;

    @BeforeEach
    void setUp() {
        when(repository.findById(Settings.ID)).thenReturn(Optional.of(row));
        mvc = MockMvcBuilders.standaloneSetup(new SettingsController(new SettingsService(repository, audit)))
                .setControllerAdvice(new ApiExceptionHandler())
                .build();
    }

    @Test
    void answersTheStoredRotationAge() throws Exception {
        mvc.perform(get("/api/admin/settings"))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.keyRotationDays").value(90));
    }

    @Test
    void zeroTurnsTheReminderOffAndIsJournalled() throws Exception {
        mvc.perform(put("/api/admin/settings").contentType("application/json").content("{\"keyRotationDays\":0}"))
                .andExpect(status().isOk())
                .andExpect(jsonPath("$.keyRotationDays").value(0));
        Assertions.assertEquals(0, row.getKeyRotationDays());
        verify(audit).recordAdmin(eq(AuditAction.SETTINGS_UPDATED), isNull(), eq("keyRotationDays=0"));
    }

    @Test
    void aNegativeAgeIsRefused() throws Exception {
        mvc.perform(put("/api/admin/settings").contentType("application/json").content("{\"keyRotationDays\":-1}"))
                .andExpect(status().isBadRequest());
        Assertions.assertEquals(90, row.getKeyRotationDays());
        verifyNoInteractions(audit);
    }
}
