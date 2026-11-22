use crate::*;

impl LitheApp {
    /// Manual tool runner: pick a registered tool, fill its parameter form,
    /// and execute it. Renders a `FormModel` (47.3.2).
    pub(crate) fn tool_test_section(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.strong("Tool test");
        let tool_names = self.agent_state.lock().unwrap().tool_names();
        let current = self.tool_test.tool.clone();
        egui::ComboBox::from_id_salt("tool_test_select")
            .selected_text(current.as_deref().unwrap_or("select a tool"))
            .show_ui(ui, |ui| {
                for name in &tool_names {
                    ui.selectable_value(&mut self.tool_test.tool, Some(name.clone()), name);
                }
                ui.selectable_value(&mut self.tool_test.tool, None, "none");
            });
        if self.tool_test.tool != self.tool_test.model_loaded_for {
            match self.tool_test.tool.clone() {
                Some(name) => self.load_tool_test(&name),
                None => {
                    self.tool_test.model = None;
                    self.tool_test.model_loaded_for = None;
                },
            }
        }
        if let Some(model) = &self.tool_test.model {
            for field in &model.fields {
                ui.horizontal_wrapped(|ui| {
                    let label = if field.required {
                        format!("* {}", field.label)
                    } else {
                        field.label.clone()
                    };
                    ui.label(label);
                    match field.kind {
                        FieldKind::Text => {
                            let buf = self.tool_test.texts.entry(field.name.clone()).or_default();
                            ui.add(
                                egui::TextEdit::singleline(buf).desired_width(TOOL_TEST_TEXT_WIDTH),
                            );
                        },
                        FieldKind::Number => {
                            let buf = self.tool_test.texts.entry(field.name.clone()).or_default();
                            ui.add(
                                egui::TextEdit::singleline(buf)
                                    .hint_text("number")
                                    .desired_width(TOOL_TEST_NUMBER_WIDTH),
                            );
                        },
                        FieldKind::Boolean => {
                            let val = self
                                .tool_test
                                .bools
                                .entry(field.name.clone())
                                .or_insert(false);
                            ui.checkbox(val, "");
                        },
                        FieldKind::Enum(ref opts) => {
                            let sel = self.tool_test.texts.entry(field.name.clone()).or_default();
                            egui::ComboBox::from_id_salt(&field.name)
                                .selected_text(sel.clone())
                                .show_ui(ui, |ui| {
                                    for opt in opts {
                                        ui.selectable_value(sel, opt.clone(), opt);
                                    }
                                });
                        },
                        FieldKind::Object | FieldKind::Array => {
                            ui.weak("unsupported for manual entry");
                        },
                    }
                });
                if !field.description.is_empty() {
                    ui.weak(&field.description);
                }
            }
            if ui.button("Run tool").clicked() {
                self.run_tool_test();
            }
        }
        if !self.tool_test.result.is_empty() {
            ui.separator();
            ui.monospace(&self.tool_test.result);
        }
    }

    /// Build the form model and input state for a newly selected tool.
    pub(crate) fn load_tool_test(&mut self, name: &str) {
        let schema = {
            let agent_state = self.agent_state.lock().unwrap();
            agent_state
                .registry
                .get(name)
                .map(|t| t.parameters_schema())
        };
        let Some(schema) = schema else {
            self.tool_test.result = format!("unknown tool: {name}");
            self.tool_test.model_loaded_for = self.tool_test.tool.clone();
            return;
        };
        match FormModel::from_schema(&schema) {
            Ok(model) => {
                let mut texts = HashMap::new();
                let mut bools = HashMap::new();
                for field in &model.fields {
                    match field_default(field) {
                        (Some(text), _) => {
                            texts.insert(field.name.clone(), text);
                        },
                        (None, Some(b)) => {
                            bools.insert(field.name.clone(), b);
                        },
                        (None, None) => {},
                    }
                }
                self.tool_test.model = Some(model);
                self.tool_test.texts = texts;
                self.tool_test.bools = bools;
                self.tool_test.result.clear();
            },
            Err(e) => self.tool_test.result = format!("form error: {e}"),
        }
        self.tool_test.model_loaded_for = self.tool_test.tool.clone();
    }

    /// Collect the form values and run the selected tool.
    pub(crate) fn run_tool_test(&mut self) {
        let Some(tool_name) = self.tool_test.tool.clone() else {
            return;
        };
        let Some(model) = self.tool_test.model.clone() else {
            return;
        };
        let mut values = Vec::new();
        for field in &model.fields {
            match collect_field_value(field, &self.tool_test.texts, &self.tool_test.bools) {
                Ok(Some(pair)) => values.push(pair),
                Ok(None) => {},
                Err(e) => {
                    self.tool_test.result = e;
                    return;
                },
            }
        }
        let args = match model.to_arguments(&values) {
            Ok(args) => args,
            Err(e) => {
                self.tool_test.result = format!("arguments error: {e}");
                return;
            },
        };
        let result = {
            let agent_state = self.agent_state.lock().unwrap();
            agent_state
                .registry
                .get(&tool_name)
                .map(|t| t.execute(&args))
        };
        self.tool_test.result = match result {
            Some(Ok(text)) => text,
            Some(Err(e)) => format!("error: {e}"),
            None => format!("unknown tool: {tool_name}"),
        };
    }
}

/// Default editor value for a form field: `(text, bool)`. Object/array fields
/// set neither and render no editor (M13).
fn field_default(field: &FormField) -> (Option<String>, Option<bool>) {
    match field.kind {
        FieldKind::Text | FieldKind::Enum(_) => {
            (
                Some(
                    field
                        .default
                        .as_ref()
                        .and_then(|d| d.as_str())
                        .unwrap_or("")
                        .to_string(),
                ),
                None,
            )
        },
        FieldKind::Number => {
            (
                Some(
                    field
                        .default
                        .as_ref()
                        .map(|d| d.to_string())
                        .unwrap_or_default(),
                ),
                None,
            )
        },
        FieldKind::Boolean => {
            (
                None,
                Some(
                    field
                        .default
                        .as_ref()
                        .and_then(|d| d.as_bool())
                        .unwrap_or(false),
                ),
            )
        },
        FieldKind::Object | FieldKind::Array => (None, None),
    }
}

/// Collect a field's runtime value from the input buffers. Emits integers for
/// whole-number inputs so tools that read `as_u64`/`as_i64` (e.g. depth,
/// timeout_secs) see a real integer instead of a float.
fn collect_field_value(
    field: &FormField,
    texts: &HashMap<String, String>,
    bools: &HashMap<String, bool>,
) -> Result<Option<(String, Value)>, String> {
    match field.kind {
        FieldKind::Text | FieldKind::Enum(_) => {
            Ok(Some((
                field.name.clone(),
                json!(texts.get(&field.name).cloned().unwrap_or_default()),
            )))
        },
        FieldKind::Number => {
            let s = texts.get(&field.name).cloned().unwrap_or_default();
            match s.trim().parse::<f64>() {
                Ok(n) => {
                    if n.fract() == 0.0 && n >= 0.0 && n <= u64::MAX as f64 {
                        Ok(Some((field.name.clone(), json!(n as u64))))
                    } else {
                        Ok(Some((field.name.clone(), json!(n))))
                    }
                },
                Err(_) => Err(format!("invalid number for '{}'", field.name)),
            }
        },
        FieldKind::Boolean => {
            Ok(Some((
                field.name.clone(),
                json!(*bools.get(&field.name).unwrap_or(&false)),
            )))
        },
        FieldKind::Object | FieldKind::Array => Ok(None),
    }
}
