// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
package ember.driver;

import com.intellij.execution.Executor;
import com.intellij.execution.ExecutionException;
import com.intellij.execution.configurations.CommandLineState;
import com.intellij.execution.configurations.ConfigurationFactory;
import com.intellij.execution.configurations.ConfigurationTypeBase;
import com.intellij.execution.configurations.GeneralCommandLine;
import com.intellij.execution.configurations.RunConfiguration;
import com.intellij.execution.configurations.RunConfigurationBase;
import com.intellij.execution.configurations.RunProfileState;
import com.intellij.execution.process.OSProcessHandler;
import com.intellij.execution.process.ProcessHandler;
import com.intellij.execution.runners.ExecutionEnvironment;
import com.intellij.icons.AllIcons;
import com.intellij.openapi.options.SettingsEditor;
import com.intellij.openapi.project.Project;
import java.nio.file.Path;
import javax.swing.JComponent;
import javax.swing.JPanel;

/** A run configuration that needs no SDK: it runs {@code java -version} with the editor's own Java. */
final class TestRun extends RunConfigurationBase<Object> {
    TestRun(Project project, ConfigurationFactory factory) {
        super(project, factory, "SecretRun");
    }

    @Override
    public SettingsEditor<? extends RunConfiguration> getConfigurationEditor() {
        return new SettingsEditor<>() {
            @Override
            protected void resetEditorFrom(RunConfiguration run) {}

            @Override
            protected void applyEditorTo(RunConfiguration run) {}

            @Override
            protected JComponent createEditor() {
                return new JPanel();
            }
        };
    }

    @Override
    public RunProfileState getState(Executor executor, ExecutionEnvironment environment) {
        return new CommandLineState(environment) {
            @Override
            protected ProcessHandler startProcess() throws ExecutionException {
                String java = Path.of(System.getProperty("java.home"), "bin", "java").toString();
                return new OSProcessHandler(new GeneralCommandLine(java, "-version"));
            }
        };
    }

    public static final class Type extends ConfigurationTypeBase {
        public Type() {
            super("EmberTestRun", "Ember test run", "", AllIcons.Actions.Execute);
            addFactory(new ConfigurationFactory(this) {
                @Override
                public String getId() {
                    return "EmberTestRun";
                }

                @Override
                public RunConfiguration createTemplateConfiguration(Project project) {
                    return new TestRun(project, this);
                }
            });
        }
    }
}
