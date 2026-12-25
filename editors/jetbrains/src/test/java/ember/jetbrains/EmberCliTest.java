// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
package ember.jetbrains;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import ember.jetbrains.EmberCli.HandEdits;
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
    void readsWhetherEmberWatchesTheFiles() {
        assertEquals(HandEdits.ON, EmberCli.readHandEdits("claude  on\nhand-edits   on   30 min after an AI tool\n"));
        assertEquals(HandEdits.OFF, EmberCli.readHandEdits("claude  on\r\n  hand-edits  off  ember auto on hand-edits\r\n"));
        assertEquals(HandEdits.UNKNOWN, EmberCli.readHandEdits("claude  on\n"));
        assertEquals(HandEdits.UNKNOWN, EmberCli.readHandEdits("hand-edits  sometimes\n"));
        assertEquals(HandEdits.UNKNOWN, EmberCli.readHandEdits(null));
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
