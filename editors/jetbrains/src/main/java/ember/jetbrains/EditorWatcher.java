// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
package ember.jetbrains;

import com.intellij.ide.IdeEventQueue;
import com.intellij.openapi.actionSystem.ActionManager;
import com.intellij.openapi.actionSystem.AnAction;
import com.intellij.openapi.actionSystem.AnActionEvent;
import com.intellij.openapi.actionSystem.AnActionResult;
import com.intellij.openapi.actionSystem.CommonDataKeys;
import com.intellij.openapi.actionSystem.DataContext;
import com.intellij.openapi.actionSystem.ex.AnActionListener;
import com.intellij.openapi.editor.Editor;
import java.awt.AWTEvent;
import java.awt.event.InputMethodEvent;
import java.awt.event.KeyEvent;
import org.jetbrains.annotations.NotNull;

/**
 * Notices when you change code with your own hands, and when you press Run.
 *
 * <p>The editor says "this text changed", never who changed it. So this looks at the key press instead: a
 * change counts only when it happens while the editor handles a key you typed, or one of the editing actions
 * in {@link Evidence}. An AI tool, a paste, git or a reformat changes the text at some other moment.
 */
final class EditorWatcher implements AnActionListener {
    // All of this runs on the one thread that handles input, so plain fields are enough.
    private Editor typedIn;
    private long beforeTyping;
    private AnActionEvent action;
    private Editor changedBy;
    private long beforeAction;

    @Override
    public void beforeEditorTyping(char c, @NotNull DataContext context) {
        typedIn = Evidence.isTyping(c) && isRealKey() ? CommonDataKeys.EDITOR.getData(context) : null;
        if (typedIn != null) beforeTyping = typedIn.getDocument().getModificationStamp();
    }

    @Override
    public void afterEditorTyping(char c, @NotNull DataContext context) {
        Editor editor = typedIn;
        typedIn = null;
        // No change: a read-only file, or a plugin like Vim keys that took the key as a command.
        if (editor != null && editor.getDocument().getModificationStamp() != beforeTyping) {
            Ember.get().edited(editor);
        }
    }

    @Override
    public void beforeActionPerformed(@NotNull AnAction started, @NotNull AnActionEvent event) {
        // Actions that a program starts have no key or mouse button behind them.
        if (event.getInputEvent() == null) return;
        if (Evidence.isRun(started.getClass()) && event.getProject() != null) {
            Ember.get().runPressed(event.getProject());
        } else if (Evidence.isEdit(ActionManager.getInstance().getId(started))) {
            changedBy = event.getData(CommonDataKeys.EDITOR);
            action = event;
            if (changedBy != null) beforeAction = changedBy.getDocument().getModificationStamp();
        }
    }

    @Override
    public void afterActionPerformed(
            @NotNull AnAction done, @NotNull AnActionEvent event, @NotNull AnActionResult result) {
        if (event != action) return;
        Editor editor = changedBy;
        action = null;
        changedBy = null;
        if (editor != null && editor.getDocument().getModificationStamp() != beforeAction) {
            Ember.get().edited(editor);
        }
    }

    /** A plugin can also "type" into an editor. Then the event being handled isn't a key press. */
    private static boolean isRealKey() {
        AWTEvent event = IdeEventQueue.getInstance().getTrueCurrentEvent();
        // Input methods are how Chinese, Japanese and accented letters are typed.
        return event instanceof KeyEvent || event instanceof InputMethodEvent;
    }
}
