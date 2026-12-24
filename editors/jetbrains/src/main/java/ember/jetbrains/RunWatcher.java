// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
package ember.jetbrains;

import com.intellij.execution.ExecutionListener;
import com.intellij.execution.process.ProcessHandler;
import com.intellij.execution.runners.ExecutionEnvironment;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.util.Key;
import org.jetbrains.annotations.NotNull;

/** Notices when something you ran yourself has started. */
final class RunWatcher implements ExecutionListener {
    private static final Key<Long> PRESSED = Key.create("ember.run.pressed");
    /** Building first can take a while. After this long, the press no longer says you are there. */
    private static final long MAX_BUILD_SECS = 120;

    private final Project project;

    RunWatcher(Project project) {
        this.project = project;
    }

    @Override
    public void processStartScheduled(@NotNull String executorId, @NotNull ExecutionEnvironment run) {
        if (Ember.get().takeRunPress(project)) run.putUserData(PRESSED, System.nanoTime());
    }

    @Override
    public void processStarted(
            @NotNull String executorId, @NotNull ExecutionEnvironment run, @NotNull ProcessHandler handler) {
        Long pressed = run.getUserData(PRESSED);
        if (pressed == null) return;
        run.putUserData(PRESSED, null);
        if (System.nanoTime() - pressed <= MAX_BUILD_SECS * 1_000_000_000L) Ember.get().ran(project);
    }
}
