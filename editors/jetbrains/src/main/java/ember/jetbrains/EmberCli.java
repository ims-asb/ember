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
import java.util.List;
import java.util.Map;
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
    /** The hand-edits watcher follows a repository this long after an AI tool was used in it. */
    private static final long WATCH_SECS = 30 * 60;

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
     * itself, so they must not be sent too. It only does that where an AI tool was used in the last half hour,
     * which its notes in the data folder say. Everywhere else, being switched on logs nothing.
     */
    static boolean watched(Map<String, String> env, String home, Path folder, long now) {
        String chosen = env.getOrDefault("EMBER_DIR", "");
        Path data = chosen.isEmpty() ? Path.of(home, ".ember") : Path.of(chosen);
        JsonObject control = json(data.resolve("control.json"));
        if (control == null) return false;
        // Not chosen: on once you were told about it.
        JsonElement on = control.get("hand_edits");
        if (on == null || on.isJsonNull()) on = control.get("hand_told");
        Path root = repository(folder);
        if (on == null || !on.isJsonPrimitive() || !on.getAsBoolean() || root == null) return false;
        try (Stream<Path> notes = Files.list(data.resolve("hand-edits"))) {
            return notes.anyMatch(file -> watches(json(file), root, now));
        } catch (IOException e) {
            return false;
        }
    }

    private static boolean watches(JsonObject note, Path root, long now) {
        if (note == null || !note.has("root") || !note.has("last_ai")) return false;
        try {
            if (now - note.get("last_ai").getAsLong() >= WATCH_SECS) return false;
            // Windows paths are noted in their long form, which Java can't read.
            String noted = note.get("root").getAsString();
            if (noted.startsWith("\\\\?\\")) noted = noted.substring(4);
            return Files.isSameFile(root, Path.of(noted));
        } catch (IOException | RuntimeException e) {
            return false;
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
