// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
package ember.jetbrains;

import java.util.Set;

/** What counts as something you did yourself. Anything not named here is not counted. */
final class Evidence {
    /**
     * Editor actions that change the text by hand. Left out on purpose: paste, undo and redo, Tab (it can
     * accept a suggestion), completion, live templates, refactoring, reformatting and quick fixes.
     */
    private static final Set<String> EDITS = Set.of(
            "EditorBackSpace", "EditorHungryBackSpace", "EditorDelete",
            "EditorDeleteToWordStart", "EditorDeleteToWordEnd",
            "EditorDeleteToWordStartInDifferentHumpsMode", "EditorDeleteToWordEndInDifferentHumpsMode",
            "EditorDeleteToLineStart", "EditorDeleteToLineEnd", "EditorDeleteLine",
            "EditorCutLineBackward", "EditorCutLineEnd", "EditorCut", "$Cut", "$Delete",
            "EditorDuplicate", "EditorDuplicateLines", "EditorJoinLines", "EditorToggleCase",
            "CommentByLineComment", "CommentByBlockComment",
            "MoveLineUp", "MoveLineDown", "MoveStatementUp", "MoveStatementDown",
            "MoveElementLeft", "MoveElementRight");

    /** The buttons, menus and gutter icons that run, debug or rerun something. */
    private static final String RUN_ACTIONS = "com.intellij.execution.";

    private Evidence() {}

    static boolean isEdit(String actionId) {
        return actionId != null && EDITS.contains(actionId);
    }

    /** Spaces and line breaks alone are not an edit, as with {@code ember auto on hand-edits}. */
    static boolean isTyping(char c) {
        return !Character.isWhitespace(c);
    }

    /** Whether an action runs something. Language plugins extend the platform's run actions. */
    static boolean isRun(Class<?> action) {
        for (Class<?> c = action; c != null; c = c.getSuperclass()) {
            if (c.getName().startsWith(RUN_ACTIONS)) return true;
        }
        return false;
    }
}
