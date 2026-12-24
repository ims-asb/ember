// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
package ember.jetbrains;

import com.intellij.openapi.fileChooser.FileChooserDescriptorFactory;
import com.intellij.openapi.options.Configurable;
import com.intellij.openapi.ui.TextBrowseFolderListener;
import com.intellij.openapi.ui.TextFieldWithBrowseButton;
import com.intellij.openapi.util.text.HtmlBuilder;
import com.intellij.openapi.util.text.HtmlChunk;
import com.intellij.ui.components.JBLabel;
import com.intellij.util.ui.FormBuilder;
import javax.swing.JComponent;
import javax.swing.JPanel;

/** Settings, Tools, Ember: what was sent, and where {@code ember} is. */
public final class EmberSettings implements Configurable {
    private TextFieldWithBrowseButton command;
    private JBLabel status;

    @Override
    public String getDisplayName() {
        return "Ember";
    }

    @Override
    public JComponent createComponent() {
        command = new TextFieldWithBrowseButton();
        command.addBrowseFolderListener(
                new TextBrowseFolderListener(FileChooserDescriptorFactory.createSingleFileNoJarsDescriptor()));
        status = new JBLabel();
        return FormBuilder.createFormBuilder()
                .addComponent(status)
                .addLabeledComponent("ember command:", command)
                .addTooltip("Leave empty to look in the usual places.")
                .addTooltip("ember status says if Ember is paused. ember explain says what each event earned.")
                .addComponentFillVertically(new JPanel(), 0)
                .getPanel();
    }

    @Override
    public boolean isModified() {
        return !command.getText().trim().equals(Ember.get().command());
    }

    @Override
    public void apply() {
        Ember.get().setCommand(command.getText());
    }

    @Override
    public void reset() {
        command.setText(Ember.get().command());
        HtmlBuilder lines = new HtmlBuilder();
        lines.appendWithSeparators(HtmlChunk.br(), Ember.get().status().lines().map(HtmlChunk::text).toList());
        status.setText(lines.wrapWith("html").toString());
    }

    @Override
    public void disposeUIResources() {
        command = null;
        status = null;
    }
}
