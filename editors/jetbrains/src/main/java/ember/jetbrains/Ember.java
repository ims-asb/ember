// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
package ember.jetbrains;

import com.intellij.ide.impl.TrustedProjects;
import com.intellij.ide.util.PropertiesComponent;
import com.intellij.notification.NotificationAction;
import com.intellij.notification.NotificationGroupManager;
import com.intellij.notification.NotificationType;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.components.Service;
import com.intellij.openapi.diagnostic.Logger;
import com.intellij.openapi.editor.Editor;
import com.intellij.openapi.fileEditor.FileDocumentManager;
import com.intellij.openapi.options.ShowSettingsUtil;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.util.Key;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.util.concurrency.AppExecutorUtil;
import java.io.IOException;
import java.nio.file.InvalidPathException;
import java.nio.file.Path;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.ThreadLocalRandom;
import java.util.concurrent.TimeUnit;

/** Decides when to tell {@code ember} about something you did, and remembers what was sent. */
@Service(Service.Level.APP)
public final class Ember {
    private static final Logger LOG = Logger.getInstance(Ember.class);
    private static final String COMMAND = "io.github.ims-asb.ember.command";
    private static final Key<Long> NEXT_EDIT = Key.create("ember.next.edit");
    private static final Key<Long> RUN_PRESSED = Key.create("ember.run.press");
    /** A run that starts later than this after a press was started by something else. */
    private static final long PRESS_SECS = 10;

    private static final String NOT_FOUND =
            "The ember command was not found. Install Ember, or choose it in Settings, Tools, Ember.";

    /** One at a time, so that a slow {@code ember} never holds up the editor. */
    private final ExecutorService worker = AppExecutorUtil.createBoundedApplicationPoolExecutor("Ember", 1);
    private boolean warned;

    private volatile int edits;
    private volatile int runs;
    private volatile int leftToWatcher;
    private volatile String problem = "";

    static Ember get() {
        return ApplicationManager.getApplication().getService(Ember.class);
    }

    String command() {
        return PropertiesComponent.getInstance().getValue(COMMAND, "");
    }

    void setCommand(String path) {
        PropertiesComponent.getInstance().setValue(COMMAND, path.trim(), "");
        problem = "";
    }

    /** You changed the text in {@code editor} by hand. */
    void edited(Editor editor) {
        Project project = editor.getProject();
        VirtualFile file = FileDocumentManager.getInstance().getFile(editor.getDocument());
        if (project == null || file == null || !file.isInLocalFileSystem() || file.getParent() == null) return;
        long now = System.nanoTime();
        Long next = project.getUserData(NEXT_EDIT);
        if (next != null && now - next < 0) return;
        Path opened = openedFolder(project);
        Path folder = path(file.getParent().getPath());
        // Settings, scratch files and library code are not this project.
        if (opened == null || folder == null || !folder.startsWith(opened)) return;
        // Ember's rules only look at the time between events, so more events would add nothing. The wait is
        // 20 to 50 seconds, different each time, like the watcher in `ember auto on hand-edits`: with a fixed
        // one, steady typing has the even rhythm that Ember takes for a script.
        long wait = ThreadLocalRandom.current().nextLong(20_000, 50_001);
        project.putUserData(NEXT_EDIT, now + TimeUnit.MILLISECONDS.toNanos(wait));
        worker.execute(() -> send("human_edit", folder, opened));
    }

    /** You pressed something that runs code. */
    void runPressed(Project project) {
        project.putUserData(RUN_PRESSED, System.nanoTime());
    }

    /** Whether the run that is starting now is the one you pressed. A press starts one run. */
    boolean takeRunPress(Project project) {
        Long pressed = project.getUserData(RUN_PRESSED);
        project.putUserData(RUN_PRESSED, null);
        return pressed != null && System.nanoTime() - pressed <= TimeUnit.SECONDS.toNanos(PRESS_SECS);
    }

    /** Something you ran has started. */
    void ran(Project project) {
        Path opened = openedFolder(project);
        if (opened != null) worker.execute(() -> send("test_run", opened, opened));
    }

    /** The project's folder, or null if nothing may be run there. */
    private static Path openedFolder(Project project) {
        // In a project you haven't trusted, the editor runs nothing, and `ember` runs git.
        if (project.getBasePath() == null || !TrustedProjects.isTrusted(project)) return null;
        return path(project.getBasePath());
    }

    private static Path path(String path) {
        try {
            return Path.of(path);
        } catch (InvalidPathException e) {
            return null;
        }
    }

    private void send(String kind, Path folder, Path opened) {
        boolean edit = kind.equals("human_edit");
        try {
            Path ember = EmberCli.find(command());
            if (ember == null) {
                problem = NOT_FOUND;
                warnOnce();
                return;
            }
            if (edit) {
                EmberCli.HandEdits watcher = EmberCli.handEdits(ember, folder);
                if (watcher == EmberCli.HandEdits.ON) {
                    leftToWatcher++;
                    return;
                }
                if (watcher == EmberCli.HandEdits.UNKNOWN) {
                    problem = "Edits are not counted: ember auto doesn't say if hand-edits is on.";
                    return;
                }
            }
            if (!EmberCli.event(ember, folder, kind, EmberCli.projectName(folder, opened))) {
                problem = "Ember couldn't log an event. Run ember doctor in a terminal.";
                return;
            }
            if (edit) edits++;
            else runs++;
            problem = "";
        } catch (IOException e) {
            // No details: the message can hold a path.
            LOG.info("couldn't run ember");
            problem = "The ember command couldn't be started.";
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    /** What was sent since the editor started, for the settings page. */
    String status() {
        String text = edits + " edits and " + runs + " runs sent since the editor started.";
        if (leftToWatcher > 0) text += "\n" + leftToWatcher + " edits left to ember auto on hand-edits, which is on.";
        if (!problem.isEmpty()) text += "\n" + problem;
        return text;
    }

    /** A tracker must not get in the way, so this is said once. */
    private void warnOnce() {
        if (warned) return;
        warned = true;
        NotificationGroupManager.getInstance()
                .getNotificationGroup("Ember")
                .createNotification("Ember isn't counting your time", NOT_FOUND, NotificationType.WARNING)
                .addAction(NotificationAction.createSimple(
                        "Open settings", () -> ShowSettingsUtil.getInstance().showSettingsDialog(null, EmberSettings.class)))
                .notify(null);
    }
}
