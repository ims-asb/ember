// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
package ember.driver;

import com.intellij.codeInsight.lookup.LookupElementBuilder;
import com.intellij.codeInsight.lookup.LookupManager;
import com.intellij.execution.ProgramRunnerUtil;
import com.intellij.execution.RunManager;
import com.intellij.execution.RunnerAndConfigurationSettings;
import com.intellij.execution.configurations.ConfigurationTypeUtil;
import com.intellij.execution.executors.DefaultRunExecutor;
import com.intellij.ide.AppLifecycleListener;
import com.intellij.ide.impl.TrustedProjects;
import com.intellij.ide.util.PropertiesComponent;
import com.intellij.openapi.actionSystem.ActionManager;
import com.intellij.openapi.actionSystem.ActionPlaces;
import com.intellij.openapi.actionSystem.AnActionEvent;
import com.intellij.openapi.actionSystem.ex.ActionUtil;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.application.ModalityState;
import com.intellij.openapi.command.WriteCommandAction;
import com.intellij.openapi.editor.Editor;
import com.intellij.openapi.editor.impl.EditorImpl;
import com.intellij.openapi.fileEditor.FileDocumentManager;
import com.intellij.openapi.fileEditor.FileEditorManager;
import com.intellij.openapi.fileEditor.OpenFileDescriptor;
import com.intellij.openapi.ide.CopyPasteManager;
import com.intellij.openapi.keymap.KeymapManager;
import com.intellij.ide.plugins.PluginManagerCore;
import com.intellij.openapi.extensions.PluginId;
import com.intellij.openapi.actionSystem.KeyboardShortcut;
import com.intellij.openapi.actionSystem.Shortcut;
import com.intellij.openapi.project.DumbService;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.project.ProjectManager;
import com.intellij.openapi.util.Key;
import com.intellij.openapi.vfs.LocalFileSystem;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.openapi.wm.IdeFocusManager;
import com.intellij.openapi.wm.WindowManager;
import com.intellij.testFramework.LightVirtualFile;
import java.awt.Component;
import java.awt.Container;
import java.awt.Point;
import java.awt.Robot;
import java.awt.datatransfer.StringSelection;
import java.awt.event.InputEvent;
import java.awt.event.InputMethodEvent;
import java.awt.event.KeyEvent;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.text.AttributedString;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import javax.swing.KeyStroke;

/** Uses the editor like a person, and like an AI tool, and checks what the real {@code ember} logged. */
final class Driver implements AppLifecycleListener {
    private static final Path LEDGER = Path.of(System.getenv("EMBER_DIR"), "ledger.jsonl");
    private static final String EMBER = System.getenv("EMBER_TEST_COMMAND");
    private static final Path RESULT = Path.of(System.getenv("EMBER_TEST_RESULT"));
    /** Long enough for `ember` to log something it shouldn't. It takes a few milliseconds. */
    private static final long QUIET_MS = 1200;

    private final StringBuilder report = new StringBuilder();
    private final List<String> failed = new ArrayList<>();
    private Robot robot;
    private Project project;
    private Path folder;
    private Editor editor;

    interface Step {
        void run() throws Exception;
    }

    @Override
    public void appStarted() {
        Thread thread = new Thread(() -> {
            try {
                test();
            } catch (Throwable e) {
                failed.add("stopped");
                report.append("STOPPED ").append(e).append('\n');
                for (StackTraceElement at : e.getStackTrace()) report.append("    ").append(at).append('\n');
            }
            report.append(failed.isEmpty() ? "ok\n" : "failed: " + failed + "\n");
            try {
                Files.writeString(RESULT, report);
            } catch (Exception e) {
                throw new IllegalStateException(e);
            }
        }, "ember test driver");
        thread.setDaemon(true);
        thread.start();
    }

    private void test() throws Exception {
        robot = new Robot();
        robot.setAutoDelay(15);
        waitFor("the project", () -> {
            Project[] open = ProjectManager.getInstance().getOpenProjects();
            if (open.length == 0 || !open[0].isInitialized()) return false;
            project = open[0];
            return WindowManager.getInstance().getFrame(project) != null;
        });
        folder = Path.of(project.getBasePath());
        // Until the editor has settled it can move the keyboard elsewhere.
        DumbService.getInstance(project).waitForSmartMode();
        open("src/SecretPlayer.java");

        // ---- your hands ----
        logs("typing", "human_edit", () -> type("abc"));
        logsNothing("typing on, seconds later", () -> type("def"), false);
        logs("backspace", "human_edit", () -> press(KeyEvent.VK_BACK_SPACE));
        logs("the comment shortcut", "human_edit", () -> shortcut("CommentByLineComment"));
        logs("deleting a line", "human_edit", () -> shortcut("EditorDeleteLine"));
        logs("an input method", "human_edit", this::inputMethod);
        logsNothing("enter, space and arrow keys", () -> {
            press(KeyEvent.VK_ENTER);
            press(KeyEvent.VK_SPACE);
            press(KeyEvent.VK_UP);
            press(KeyEvent.VK_TAB);
        });

        // ---- not your typing ----
        logsNothing("text a plugin writes", () -> write("int ai = 1;\n"));
        logsNothing("text a plugin types", () -> edt(() -> ((EditorImpl) editor).type("ai")));
        logsNothing("an editing action a plugin runs", () -> edt(this::pluginBackspace));
        logsNothing("paste", () -> {
            edt(() -> CopyPasteManager.getInstance().setContents(new StringSelection("int pasted;")));
            shortcut("$Paste");
        });
        logsNothing("undo", () -> shortcut("$Undo"));
        logsNothing("an accepted suggestion", () -> {
            edt(() -> LookupManager.getInstance(project).showLookup(editor, LookupElementBuilder.create("suggested")));
            Thread.sleep(300);
            press(KeyEvent.VK_ENTER);
            waitFor("the suggestion", () -> editor.getDocument().getText().contains("suggested"));
        });
        logsNothing("a file an AI tool changes on disk", () -> {
            edt(() -> FileDocumentManager.getInstance().saveAllDocuments());
            Files.writeString(folder.resolve("src/SecretPlayer.java"), "class SecretPlayer { int ai; }\n");
            edt(() -> file("src/SecretPlayer.java").refresh(false, false));
            waitFor("the new text", () -> editor.getDocument().getText().contains("int ai; }"));
        });

        // ---- Ember's own switches ----
        ember("pause");
        logsNothing("typing while Ember is paused", () -> type("a"));
        ember("resume");
        ember("exclude", folder.resolve("private").toString());
        open("private/SecretDiary.java");
        logsNothing("typing in an excluded project", () -> type("a"));
        open("src/SecretPlayer.java");
        logs("typing next to an excluded project", "human_edit", () -> type("a"));
        ember("auto", "on", "hand-edits");
        logs("typing with hand-edits on and no AI tool used here", "human_edit", () -> type("a"));
        Path note = watch();
        logsNothing("typing while Ember watches the files itself", () -> type("a"));
        Files.delete(note);
        ember("auto", "off", "hand-edits");

        // ---- places that are not the project ----
        open("../elsewhere/Notes.java");
        logsNothing("typing in a file outside the project", () -> type("a"));
        edt(() -> editor = FileEditorManager.getInstance(project)
                .openTextEditor(new OpenFileDescriptor(project, new LightVirtualFile("Memory.java", "")), true));
        focus();
        logsNothing("typing in something that is no file", () -> type("a"));
        open("src/SecretPlayer.java");
        edt(() -> TrustedProjects.setTrusted(project, false));
        logsNothing("typing in a project you don't trust", () -> type("a"));
        edt(() -> TrustedProjects.setTrusted(project, true));
        // Newer editors open the files again now.
        waitFor("the project to be trusted again", () -> TrustedProjects.isTrusted(project));
        Thread.sleep(1000);
        open("src/SecretPlayer.java");

        Files.move(folder.resolve(".git"), folder.resolve("git-gone"));
        logs("typing without a repository", "human_edit", () -> type("a"));
        Files.move(folder.resolve("git-gone"), folder.resolve(".git"));

        String key = "io.github.ims-asb.ember.command";
        PropertiesComponent.getInstance().setValue(key, folder.resolve("no-ember").toString());
        logsNothing("typing without ember installed", () -> type("a"));
        PropertiesComponent.getInstance().unsetValue(key);

        // ---- running ----
        // The editor holds a run back while it indexes, as after it finds a new Java.
        // PyCharm indexes again and again while it first reads its Python, so wait until it stays done.
        int[] calm = {0};
        waitFor("indexing to stay done", () -> {
            Thread.sleep(1000);
            calm[0] = DumbService.isDumb(project) ? 0 : calm[0] + 1;
            return calm[0] >= 20;
        });
        AtomicReference<RunnerAndConfigurationSettings> run = new AtomicReference<>();
        edt(() -> {
            RunManager runs = RunManager.getInstance(project);
            var type = ConfigurationTypeUtil.findConfigurationType(TestRun.Type.class);
            run.set(runs.createConfiguration("SecretRun", type.getConfigurationFactories()[0]));
            // Otherwise the editor asks whether to stop the last run first.
            run.get().getConfiguration().setAllowRunningInParallel(true);
            runs.addConfiguration(run.get());
            runs.setSelectedConfiguration(run.get());
        });
        logsNothing("a run a plugin starts", () -> edt(() ->
                ProgramRunnerUtil.executeConfiguration(run.get(), DefaultRunExecutor.getRunExecutorInstance())));
        logs("the run shortcut", "test_run", () -> shortcut("Run"));
        logsNothing("a run a plugin starts after yours", () -> edt(() ->
                ProgramRunnerUtil.executeConfiguration(run.get(), DefaultRunExecutor.getRunExecutorInstance())));
        logs("the run button", "test_run", this::clickRun);
    }

    // ---- checks ----

    private void logs(String what, String kind, Step step) throws Exception {
        clearWait();
        int before = lines().size();
        long stamp = editor.getDocument().getModificationStamp();
        step.run();
        long until = System.nanoTime() + TimeUnit.SECONDS.toNanos(10);
        while (lines().size() == before && System.nanoTime() < until) Thread.sleep(50);
        Thread.sleep(300);
        List<String> now = lines();
        List<String> added = now.subList(before, now.size());
        boolean ok = added.size() == 1
                && added.get(0).contains("\"" + kind + "\"")
                && added.get(0).contains("\"tool\":\"jetbrains\"")
                && added.get(0).contains("\"project\":\"game\"")
                // An edit must not claim a size: it could hold lines an AI tool wrote.
                && !(kind.equals("human_edit") && added.get(0).contains("\"diff\""));
        String seen = added + (kind.equals("human_edit") && editor.getDocument().getModificationStamp() == stamp
                ? ", no change" : "") + ", " + pluginStatus();
        check(ok, what + " logs one " + kind, seen);
    }

    private void logsNothing(String what, Step step) throws Exception {
        logsNothing(what, step, true);
    }

    private void logsNothing(String what, Step step, boolean clear) throws Exception {
        if (clear) clearWait();
        int before = lines().size();
        long stamp = editor.getDocument().getModificationStamp();
        step.run();
        Thread.sleep(QUIET_MS);
        // Otherwise a key press that went nowhere would pass.
        boolean changed = what.contains("run") || editor.getDocument().getModificationStamp() != stamp;
        List<String> now = lines();
        check(changed && now.size() == before, what + " logs nothing", changed ? now.subList(before, now.size()) : "no change");
    }

    private void check(boolean ok, String what, Object seen) {
        if (!ok && failed.isEmpty()) picture();
        report.append(ok ? "  ok    " : "  FAIL  ").append(what);
        if (!ok) {
            report.append("  got: ").append(seen);
            failed.add(what);
        }
        report.append('\n');
        // So that a run that hangs says how far it got.
        try {
            Files.writeString(Path.of(RESULT + ".part"), report);
        } catch (java.io.IOException e) {
            throw new java.io.UncheckedIOException(e);
        }
    }

    /** The screen at the first failure, printed by run.py, to see what was in the way. */
    private void picture() {
        try {
            var screen = robot.createScreenCapture(
                    new java.awt.Rectangle(java.awt.Toolkit.getDefaultToolkit().getScreenSize()));
            var small = new java.awt.image.BufferedImage(
                    1000, 1000 * screen.getHeight() / screen.getWidth(), java.awt.image.BufferedImage.TYPE_INT_RGB);
            var draw = small.createGraphics();
            draw.drawImage(screen.getScaledInstance(small.getWidth(), small.getHeight(), java.awt.Image.SCALE_SMOOTH), 0, 0, null);
            draw.dispose();
            javax.imageio.ImageIO.write(small, "jpg", Path.of(RESULT + ".jpg").toFile());
        } catch (Exception e) {
            report.append("  (no picture: ").append(e).append(")\n");
        }
    }

    /** What the plugin says on its settings page, to explain a failure. */
    private static String pluginStatus() throws Exception {
        var plugin = PluginManagerCore.getPlugin(PluginId.getId("io.github.ims-asb.ember"));
        Class<?> ember = Class.forName("ember.jetbrains.Ember", true, plugin.getPluginClassLoader());
        var status = ember.getDeclaredMethod("status");
        status.setAccessible(true);
        return "the plugin says: " + status.invoke(ApplicationManager.getApplication().getService(ember));
    }

    private static List<String> lines() throws Exception {
        return Files.exists(LEDGER) ? Files.readAllLines(LEDGER) : List.of();
    }

    /** The plugin waits 20 to 50 seconds between edits. Forget that, so that the test needn't. */
    private void clearWait() {
        Key<?> key = Key.findKeyByName("ember.next.edit");
        if (key != null) project.putUserData(key, null);
    }

    private static void waitFor(String what, java.util.concurrent.Callable<Boolean> done) throws Exception {
        long until = System.nanoTime() + TimeUnit.SECONDS.toNanos(180);
        while (!done.call()) {
            if (System.nanoTime() > until) throw new IllegalStateException("waited too long for " + what);
            Thread.sleep(50);
        }
    }

    // ---- a person ----

    private void type(String text) {
        for (char c : text.toCharArray()) press(KeyEvent.getExtendedKeyCodeForChar(c));
        robot.waitForIdle();
    }

    private void press(int key) {
        robot.keyPress(key);
        robot.keyRelease(key);
        robot.waitForIdle();
    }

    /** Presses the keys that the current keymap has for an action. */
    private void shortcut(String action) {
        for (Shortcut shortcut : KeymapManager.getInstance().getActiveKeymap().getShortcuts(action)) {
            if (!(shortcut instanceof KeyboardShortcut keys) || keys.getSecondKeyStroke() != null) continue;
            KeyStroke stroke = keys.getFirstKeyStroke();
            int[][] all = {
                {InputEvent.CTRL_DOWN_MASK, KeyEvent.VK_CONTROL},
                {InputEvent.SHIFT_DOWN_MASK, KeyEvent.VK_SHIFT},
                {InputEvent.ALT_DOWN_MASK, KeyEvent.VK_ALT},
                {InputEvent.META_DOWN_MASK, KeyEvent.VK_META}
            };
            for (int[] held : all) if ((stroke.getModifiers() & held[0]) != 0) robot.keyPress(held[1]);
            press(stroke.getKeyCode());
            for (int[] held : all) if ((stroke.getModifiers() & held[0]) != 0) robot.keyRelease(held[1]);
            robot.waitForIdle();
            return;
        }
        throw new IllegalStateException("no shortcut for " + action);
    }

    /** What Java sends when an input method (for Chinese, say) has finished a character. */
    private void inputMethod() throws Exception {
        Component target = editor.getContentComponent();
        java.awt.Toolkit.getDefaultToolkit().getSystemEventQueue().postEvent(new InputMethodEvent(
                target, InputMethodEvent.INPUT_METHOD_TEXT_CHANGED, new AttributedString("\u4f60").getIterator(), 1, null, null));
        edt(() -> {});
    }

    private void clickRun() throws Exception {
        AtomicReference<Point> at = new AtomicReference<>();
        edt(() -> {
            Component button = find(WindowManager.getInstance().getFrame(project), "Run");
            if (button == null) throw new IllegalStateException("no run button");
            Point corner = button.getLocationOnScreen();
            at.set(new Point(corner.x + button.getWidth() / 2, corner.y + button.getHeight() / 2));
        });
        robot.mouseMove(at.get().x, at.get().y);
        Thread.sleep(200);
        robot.mousePress(InputEvent.BUTTON1_DOWN_MASK);
        robot.mouseRelease(InputEvent.BUTTON1_DOWN_MASK);
        robot.waitForIdle();
    }

    /** The button in the window's toolbar whose tooltip name starts with {@code name}. */
    private static Component find(Component from, String name) {
        if (from instanceof com.intellij.openapi.actionSystem.impl.ActionButton button && button.isShowing()) {
            String text = button.getPresentation().getText();
            if (text != null && text.startsWith(name) && button.getPresentation().isEnabled()) return button;
        }
        if (from instanceof Container container) {
            for (Component child : container.getComponents()) {
                Component found = find(child, name);
                if (found != null) return found;
            }
        }
        return null;
    }

    // ---- a plugin or an AI tool ----

    private void write(String text) throws Exception {
        edt(() -> WriteCommandAction.runWriteCommandAction(project, () -> editor.getDocument().insertString(0, text)));
    }

    private void pluginBackspace() {
        var action = ActionManager.getInstance().getAction("EditorBackSpace");
        var context = com.intellij.ide.DataManager.getInstance().getDataContext(editor.getContentComponent());
        editor.getCaretModel().moveToOffset(5);
        ActionUtil.performActionDumbAwareWithCallbacks(
                action, AnActionEvent.createFromAnAction(action, null, ActionPlaces.UNKNOWN, context));
    }

    // ---- the project ----

    private VirtualFile file(String name) {
        return LocalFileSystem.getInstance().refreshAndFindFileByNioFile(folder.resolve(name).normalize());
    }

    private void open(String name) throws Exception {
        edt(() -> editor = FileEditorManager.getInstance(project)
                .openTextEditor(new OpenFileDescriptor(project, file(name), 0), true));
        focus();
    }

    private void focus() throws Exception {
        edt(() -> IdeFocusManager.getInstance(project).requestFocus(editor.getContentComponent(), true));
        waitFor("the keyboard", () -> editor.getContentComponent().isFocusOwner());
    }

    /** What a hook of an AI tool notes, so that Ember's watcher looks at this project. */
    private Path watch() throws IOException {
        Path notes = Files.createDirectories(LEDGER.resolveSibling("hand-edits"));
        String root = Path.of(project.getBasePath()).toString().replace("\\", "\\\\");
        return Files.writeString(notes.resolve("test.json"), "{\"root\":\"" + root
                + "\",\"last_ai\":" + System.currentTimeMillis() / 1000 + ",\"running\":{}}");
    }

    private static void ember(String... args) throws Exception {
        List<String> command = new ArrayList<>(List.of(EMBER));
        command.addAll(List.of(args));
        Process process = new ProcessBuilder(command).redirectErrorStream(true).start();
        String output = new String(process.getInputStream().readAllBytes());
        if (process.waitFor() != 0) throw new IllegalStateException(command + ": " + output);
    }

    private static void edt(Step step) throws Exception {
        AtomicReference<Exception> thrown = new AtomicReference<>();
        ApplicationManager.getApplication().invokeAndWait(() -> {
            try {
                step.run();
            } catch (Exception e) {
                thrown.set(e);
            }
        }, ModalityState.nonModal());
        if (thrown.get() != null) throw thrown.get();
    }
}
