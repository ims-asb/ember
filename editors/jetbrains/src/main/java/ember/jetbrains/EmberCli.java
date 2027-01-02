// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
package ember.jetbrains;

import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParseException;
import com.google.gson.JsonParser;
import com.intellij.openapi.util.SystemInfo;
import com.intellij.util.EnvironmentUtil;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.InvalidPathException;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.concurrent.TimeUnit;
import java.util.stream.Stream;

/**
 * Runs the installed {@code ember} command. Nothing else in the plugin talks to Ember.
 *
 * <p>Only {@code ember --version} and {@code ember event} are ever run, with no file name or path in the
 * arguments. {@code ember} obeys {@code ember pause} and {@code ember exclude} by itself: it looks
 * at the folder it is started in.
 */
final class EmberCli {
    static final String TOOL = "jetbrains";
    private static final long TIMEOUT_SECS = 20;

    // When Ember's own watcher looks at a repository: see handedits.rs.
    /** This long after an AI tool was used in it. */
    private static final long AI_SECS = 30 * 60;
    /** With no AI around: this long after your last commit or counted edit in it. */
    private static final long REMEMBER_SECS = 30 * 86_400;
    /** And only for a change saved this shortly after you used a coding app. */
    private static final long AT_WORK_SECS = 60;
    /** At most this many repositories with AI around, and as many without. */
    private static final int MAX_REPOS = 5;

    private EmberCli() {}

    /** The one found last, so that it is asked who it is only once. */
    private static volatile Path known;

    /** The {@code ember} to run, or null. {@code chosen} is the path from Settings, or empty. */
    static Path find(String chosen) throws InterruptedException {
        List<Path> found = candidates(
                chosen, EnvironmentUtil.getEnvironmentMap(), System.getProperty("user.home"), SystemInfo.isWindows);
        if (known != null && found.contains(known)) return known;
        for (Path path : found) {
            if (isEmber(path)) {
                known = path;
                return path;
            }
        }
        return null;
    }

    /** Ember.js, a web framework, has a command with the same name. */
    private static boolean isEmber(Path path) throws InterruptedException {
        try {
            return isVersion(output(path, path.getParent(), List.of("--version")));
        } catch (IOException e) {
            return false;
        }
    }

    static boolean isVersion(String output) {
        return output != null && output.matches("(?s)ember \\d+\\.\\d+.*");
    }

    /** Every place {@code ember} may be, best first. */
    static List<Path> candidates(String chosen, Map<String, String> env, String home, boolean windows) {
        String name = windows ? "ember.exe" : "ember";
        List<Path> found = new ArrayList<>();
        if (!chosen.isBlank()) {
            addProgram(found, chosen.trim(), "");
            return found;
        }
        List<String> folders = new ArrayList<>(List.of(env.getOrDefault("PATH", "").split(File.pathSeparator)));
        // An editor started from the desktop often doesn't get the terminal's PATH.
        if (windows) folders.add(env.getOrDefault("LOCALAPPDATA", "") + "/Ember/bin");
        folders.addAll(List.of(home + "/.local/bin", home + "/.cargo/bin"));
        if (!windows) folders.addAll(List.of("/usr/local/bin", "/opt/homebrew/bin"));
        for (String folder : folders) addProgram(found, folder, name);
        String noted = note(env, home);
        if (noted != null) addProgram(found, noted, "");
        return found;
    }

    /** The program {@code ember setup} named in Ember's data folder, or null. */
    private static String note(Map<String, String> env, String home) {
        try {
            String dir = env.getOrDefault("EMBER_DIR", "");
            Path note = (dir.isEmpty() ? Path.of(home, ".ember") : Path.of(dir)).resolve("program");
            String program = Files.readString(note).strip();
            return program.isEmpty() ? null : program;
        } catch (IOException | InvalidPathException e) {
            return null;
        }
    }

    private static void addProgram(List<Path> found, String folder, String name) {
        try {
            Path path = Path.of(folder, name);
            // A relative entry in PATH could mean a file inside the project.
            if (path.isAbsolute() && Files.isRegularFile(path) && Files.isExecutable(path)) found.add(path);
        } catch (InvalidPathException e) {
            // Not a place it can be.
        }
    }

    /** What {@code ember} prints, or null if it fails or takes too long. */
    private static String output(Path ember, Path folder, List<String> args) throws IOException, InterruptedException {
        Process process = builder(ember, folder, args).start();
        process.getOutputStream().close();
        if (!process.waitFor(TIMEOUT_SECS, TimeUnit.SECONDS)) {
            process.destroy();
            return null;
        }
        String output = new String(process.getInputStream().readAllBytes(), StandardCharsets.UTF_8);
        return process.exitValue() == 0 ? output : null;
    }

    /**
     * Whether Ember's own watcher is looking at the repository {@code folder} is in. It logs your edits there
     * itself, so they must not be sent too. It does that where an AI tool was used in the last half hour, and,
     * while you use a coding app, in the ones you used lately without one. Its notes in the data folder say
     * which. Everywhere else, being switched on logs nothing.
     */
    static boolean watched(Map<String, String> env, String home, Path folder, long now) {
        String chosen = env.getOrDefault("EMBER_DIR", "");
        Path data = chosen.isEmpty() ? Path.of(home, ".ember") : Path.of(chosen);
        JsonObject control = json(data.resolve("control.json"));
        Path root = repository(folder);
        if (control == null || root == null || !on(control, "hand_edits", "hand_told")) return false;
        List<Note> notes;
        try (Stream<Path> files = Files.list(data.resolve("hand-edits"))) {
            notes = files.map(file -> Note.read(json(file))).filter(Objects::nonNull).toList();
        } catch (IOException e) {
            return false;
        }
        List<Note> aroundAi = notes.stream()
                .filter(note -> now - note.lastAi < AI_SECS)
                .sorted(Comparator.comparingLong(Note::lastAi).reversed())
                .limit(MAX_REPOS)
                .toList();
        if (aroundAi.stream().anyMatch(note -> note.isAt(root))) return true;
        boolean alone = on(control, "activity", "activity_told") && on(control, "hand_coding", "hand_told");
        return alone && atWork(data, now) && notes.stream()
                .filter(note -> !aroundAi.contains(note) && now - note.lastUsed() < REMEMBER_SECS)
                .sorted(Comparator.comparingLong(Note::lastUsed).reversed())
                .limit(MAX_REPOS)
                .anyMatch(note -> note.isAt(root));
    }

    /** A switch of Ember's. Not chosen: on once you were told about it. */
    private static boolean on(JsonObject control, String name, String told) {
        JsonElement on = control.get(name);
        if (on == null || on.isJsonNull()) on = control.get(told);
        return on != null && on.isJsonPrimitive() && on.getAsBoolean();
    }

    /** Whether you used a coding app just now, as Ember's activity watcher notes it. */
    private static boolean atWork(Path data, long now) {
        try {
            return now - Long.parseLong(Files.readString(data.resolve("activity_at_work")).strip()) <= AT_WORK_SECS;
        } catch (IOException | NumberFormatException e) {
            return false;
        }
    }

    /** What the watcher noted about one repository. */
    private record Note(String root, long lastAi, long lastYou) {
        /** Null if it can't be read. */
        static Note read(JsonObject note) {
            try {
                if (note == null || !note.has("root")) return null;
                long you = note.has("last_you") ? note.get("last_you").getAsLong() : 0;
                long ai = note.has("last_ai") ? note.get("last_ai").getAsLong() : 0;
                return new Note(note.get("root").getAsString(), ai, you);
            } catch (RuntimeException e) {
                return null;
            }
        }

        long lastUsed() {
            return Math.max(lastAi, lastYou);
        }

        boolean isAt(Path folder) {
            try {
                // Windows paths are noted in their long form, which Java can't read.
                String noted = root.startsWith("\\\\?\\") ? root.substring(4) : root;
                return Files.isSameFile(folder, Path.of(noted));
            } catch (IOException | InvalidPathException e) {
                return false;
            }
        }
    }

    private static JsonObject json(Path file) {
        try {
            JsonElement read = JsonParser.parseString(Files.readString(file));
            return read.isJsonObject() ? read.getAsJsonObject() : null;
        } catch (IOException | JsonParseException e) {
            // Not there, or being written right now.
            return null;
        }
    }

    /** The nearest folder with a {@code .git}, or null. */
    private static Path repository(Path folder) {
        for (Path at = folder; at != null; at = at.getParent()) {
            if (Files.exists(at.resolve(".git"))) return at;
        }
        return null;
    }

    /** Logs an event in {@code folder}. False if {@code ember} couldn't. */
    static boolean event(Path ember, Path folder, String kind, String project) throws IOException, InterruptedException {
        List<String> args = new ArrayList<>(List.of("event", kind, "--tool", TOOL));
        if (project != null) args.addAll(List.of("--project", project));
        ProcessBuilder builder = builder(ember, folder, args);
        builder.redirectOutput(ProcessBuilder.Redirect.DISCARD);
        if (kind.equals("human_edit")) {
            // `ember event human_edit` sizes an edit by everything that changed in the repository since the
            // last one, so lines an AI tool wrote would be logged as yours. Until `ember` can be told the
            // size, an edit goes in with none: without a repository to look at, `ember` leaves the size out.
            builder.environment().put("GIT_DIR", ember.resolve("size-unknown").toString());
        }
        Process process = builder.start();
        process.getOutputStream().close();
        return process.waitFor(TIMEOUT_SECS, TimeUnit.SECONDS) && process.exitValue() == 0;
    }

    private static ProcessBuilder builder(Path ember, Path folder, List<String> args) {
        List<String> command = new ArrayList<>(List.of(ember.toString()));
        command.addAll(args);
        ProcessBuilder builder = new ProcessBuilder(command).directory(folder.toFile());
        // The terminal's environment: it can say where Ember keeps its data, and where git is.
        builder.environment().putAll(EnvironmentUtil.getEnvironmentMap());
        return builder.redirectError(ProcessBuilder.Redirect.DISCARD);
    }

    /**
     * {@code ember} names the project after the nearest folder with a {@code .git}. Without one it would take
     * the name of the edited file's own folder, so then the name to use is the opened project's. Null means
     * {@code ember} can work it out.
     */
    static String projectName(Path folder, Path opened) {
        if (repository(folder) != null) return null;
        Path name = opened.getFileName();
        return name == null ? null : name.toString();
    }
}
