// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
package ember.jetbrains;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class EmberCliTest {
    @TempDir
    Path home;

    @Test
    void looksInPathFirstThenWhereTheInstallerPutsIt() throws IOException {
        Path inPath = program("tools/ember");
        Path installed = program(".local/bin/ember");
        Map<String, String> env = Map.of("PATH", home.resolve("empty") + File.pathSeparator + home.resolve("tools"));
        assertEquals(List.of(inPath, installed), ours("", env, false));
        assertEquals(List.of(installed), ours("", Map.of(), false));
    }

    @Test
    void looksWhereTheWindowsInstallerPutsIt() throws IOException {
        Path installed = program("AppData/Ember/bin/ember.exe");
        program(".local/bin/ember");
        assertEquals(List.of(installed), ours("", Map.of("LOCALAPPDATA", home.resolve("AppData").toString()), true));
    }

    @Test
    void aChosenCommandIsTheOnlyOne() throws IOException {
        Path chosen = program("mine");
        program(".local/bin/ember");
        assertEquals(List.of(chosen), ours(" " + chosen + " ", Map.of(), false));
        assertEquals(List.of(), ours(home.resolve("gone").toString(), Map.of(), false));
        assertEquals(List.of(), ours("ember", Map.of(), false));
    }

    @Test
    void neverRunsAProgramFromAFolderThatDependsOnWhereItIsStarted() {
        String path = String.join(File.pathSeparator, "", ".", "bin", "node_modules/.bin");
        assertEquals(List.of(), ours("", Map.of("PATH", path), false));
    }

    @Test
    void tellsEmberFromEmberJs() {
        assertTrue(EmberCli.isVersion("ember 0.1.1\n"));
        assertFalse(EmberCli.isVersion("ember-cli: 5.12.0\nnode: 22.1.0\n"));
        assertFalse(EmberCli.isVersion(""));
        assertFalse(EmberCli.isVersion(null));
    }

    @Test
    void leavesAnEditToTheWatcherOnlyWhereItIsWatching() throws IOException {
        Path data = Files.createDirectories(home.resolve(".ember"));
        Path game = Files.createDirectories(home.resolve("game/.git")).getParent();
        Path src = Files.createDirectories(game.resolve("src"));
        Files.writeString(data.resolve("control.json"), "{\"paused\":false,\"hand_told\":true}");
        // Switched on, but no AI tool was used here: the watcher isn't looking.
        assertFalse(watched(src, 10_000));
        Path notes = Files.createDirectories(data.resolve("hand-edits"));
        String root = game.toString().replace("\\", "\\\\");
        Files.writeString(notes.resolve("a.json"), "{\"root\":\"" + root + "\",\"project\":\"game\",\"last_ai\":10000}");
        assertTrue(watched(src, 10_000));
        assertFalse(watched(src, 10_000 + 30 * 60));
        assertFalse(watched(home, 10_000));
        Files.writeString(data.resolve("control.json"), "{\"hand_told\":true,\"hand_edits\":false}");
        assertFalse(watched(src, 10_000));
        Files.writeString(data.resolve("control.json"), "{\"hand_told\":false,\"hand_edits\":null}");
        assertFalse(watched(src, 10_000));
        // Where the data is can be chosen.
        Files.writeString(data.resolve("control.json"), "{\"hand_edits\":true}");
        assertTrue(EmberCli.watched(Map.of("EMBER_DIR", data.toString()), "nowhere", src, 10_000));
    }

    @Test
    void leavesTheProjectsYouCodeInWithoutAiToTheWatcherToo() throws IOException {
        Path game = Files.createDirectories(home.resolve("game"));
        Files.createDirectory(game.resolve(".git"));
        Path data = Files.createDirectories(home.resolve(".ember"));
        Path notes = Files.createDirectories(data.resolve("hand-edits"));
        long now = 1_700_000_000;
        Files.writeString(data.resolve("control.json"), "{\"hand_told\":true,\"activity_told\":true}");
        note(notes, game, now - 86_400);
        // Nothing says that you use a coding app.
        assertFalse(watched(game, now));
        Files.writeString(data.resolve("activity_at_work"), "" + (now - 10));
        assertTrue(watched(game, now));
        // It takes only what is saved within a minute of that.
        assertFalse(watched(game, now + 51));
        for (String off : List.of("hand_edits", "hand_coding", "activity")) {
            Files.writeString(
                    data.resolve("control.json"),
                    "{\"hand_told\":true,\"activity_told\":true,\"" + off + "\":false}");
            assertFalse(watched(game, now), off);
        }
        Files.writeString(data.resolve("control.json"), "{\"hand_told\":true,\"activity_told\":true}");
        // It looks at five, the ones used last.
        for (int i = 0; i < 5; i++) note(notes, home.resolve("other" + i), now - 60);
        assertFalse(watched(game, now));
        note(notes, game, now - 31 * 86_400);
        assertFalse(watched(game, now));
    }

    private static void note(Path notes, Path root, long lastYou) throws IOException {
        String path = root.toString().replace("\\", "\\\\");
        Files.writeString(
                notes.resolve(root.getFileName() + ".json"),
                "{\"root\":\"" + path + "\",\"project\":\"x\",\"last_ai\":0,\"last_you\":" + lastYou + "}");
    }

    private boolean watched(Path folder, long now) {
        return EmberCli.watched(Map.of(), home.toString(), folder, now);
    }

    @Test
    void namesTheProjectOnlyWhereEmberCannot() throws IOException {
        Path opened = Files.createDirectories(home.resolve("game"));
        Path folder = Files.createDirectories(opened.resolve("src/ui"));
        assertEquals("game", EmberCli.projectName(folder, opened));
        Files.createDirectory(opened.resolve(".git"));
        assertNull(EmberCli.projectName(folder, opened));
    }

    /** What is found in the test's folder. The computer may have an {@code ember} of its own elsewhere. */
    private List<Path> ours(String chosen, Map<String, String> env, boolean windows) {
        return EmberCli.candidates(chosen, env, home.toString(), windows).stream()
                .filter(path -> path.startsWith(home) || !path.isAbsolute())
                .toList();
    }

    private Path program(String name) throws IOException {
        Path file = home.resolve(name);
        Files.createDirectories(file.getParent());
        Files.createFile(file);
        assertTrue(file.toFile().setExecutable(true));
        return file;
    }
}
