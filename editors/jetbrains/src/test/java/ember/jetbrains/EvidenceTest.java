// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
package ember.jetbrains;

import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.intellij.execution.actions.RunContextAction;
import com.intellij.openapi.actionSystem.AnAction;
import java.util.List;
import org.junit.jupiter.api.Test;

class EvidenceTest {
    @Test
    void editsMadeWithTheKeyboardCount() {
        for (String id : List.of("EditorBackSpace", "EditorDeleteLine", "CommentByLineComment", "MoveLineUp")) {
            assertTrue(Evidence.isEdit(id), id);
        }
    }

    @Test
    void actionsThatCanPutInTextYouDidNotWriteDoNot() {
        for (String id : List.of("$Paste", "EditorPaste", "PasteMultiple", "$Undo", "$Redo", "EditorTab", "EditorEnter",
                "EditorChooseLookupItem", "InsertInlineCompletionAction", "ReformatCode", "RenameElement",
                "ShowIntentionActions", "ExpandLiveTemplateByTab", "copilot.applyInlays")) {
            assertFalse(Evidence.isEdit(id), id);
        }
        assertFalse(Evidence.isEdit(null));
    }

    @Test
    void spacesAndLineBreaksAreNotTyping() {
        for (char c : " \t\n\r".toCharArray()) assertFalse(Evidence.isTyping(c));
        for (char c : "a1{你é".toCharArray()) assertTrue(Evidence.isTyping(c));
    }

    @Test
    void runActionsAreFoundByWhatTheyExtend() {
        abstract class LanguageRunAction extends RunContextAction {
            LanguageRunAction() {
                super(null);
            }
        }
        assertTrue(Evidence.isRun(RunContextAction.class));
        assertTrue(Evidence.isRun(LanguageRunAction.class));
        assertFalse(Evidence.isRun(AnAction.class));
    }
}
