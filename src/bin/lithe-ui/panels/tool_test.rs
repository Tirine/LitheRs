use crate::*;

impl LitheApp {
    /// Manual tool runner: pick a registered tool, fill its parameter form,
    /// and execute it. Renders a `FormModel` (47.3.2).
    pub(crate) fn tool_test_section(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.strong("Tool test");
        let tool_names: Vec<String> = {
            let agent_state = self.agent_state.lock().unwrap();
            agent_state
                .registry
                .iter()
                .map(|t| t.name().to_string())
                .collect()
        };
        let current = self.tool_test_tool.clone();
        egui::ComboBox::from_id_salt("tool_test_select")
            .selected_text(current.as_deref().unwrap_or("select a tool"))
            .show_ui(ui, |ui| {
                for name in &tool_names {
                    ui.selectable_value(&mut self.tool_test_tool, Some(name.clone()), name);
                }
                ui.selectable_value(&mut self.tool_test_tool, None, "none");
            });
        if self.tool_test_tool != self.tool_test_model_for {
            match self.tool_test_tool.clone() {
                Some(name) => self.load_tool_test(&name),
                None => {
                    self.tool_test_model = None;
                    self.tool_test_model_for = None;
                },
            }
        }
        if let Some(model) = &self.tool_test_model {
            let model = model.clone();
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
                            let buf = self.tool_test_texts.entry(field.name.clone()).or_default();
                            ui.add(egui::TextEdit::singleline(buf).desired_width(180.0));
                        },
                        FieldKind::Number => {
                            let buf = self.tool_test_texts.entry(field.name.clone()).or_default();
                            ui.add(
                                egui::TextEdit::singleline(buf)
                                    .hint_text("number")
                                    .desired_width(80.0),
                            );
                        },
                        FieldKind::Boolean => {
                            let val = self
                                .tool_test_bools
                                .entry(field.name.clone())
                                .or_insert(false);
                            ui.checkbox(val, "");
                        },
                        FieldKind::Enum(ref opts) => {
                            let sel = self.tool_test_texts.entry(field.name.clone()).or_default();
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
        if !self.tool_test_result.is_empty() {
            ui.separator();
            ui.monospace(&self.tool_test_result);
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
            self.tool_test_result = format!("unknown tool: {name}");
            self.tool_test_model_for = self.tool_test_tool.clone();
            return;
        };
        match FormModel::from_schema(&schema) {
            Ok(model) => {
                let mut texts = HashMap::new();
                let mut bools = HashMap::new();
                for field in &model.fields {
                    match field.kind {
                        FieldKind::Text | FieldKind::Enum(_) => {
                            let v = field
                                .default
                                .as_ref()
                                .and_then(|d| d.as_str())
                                .unwrap_or("")
                                .to_string();
                            texts.insert(field.name.clone(), v);
                        },
                        FieldKind::Number => {
                            let v = field
                                .default
                                .as_ref()
                                .map(|d| d.to_string())
                                .unwrap_or_default();
                            texts.insert(field.name.clone(), v);
                        },
                        FieldKind::Boolean => {
                            let v = field
                                .default
                                .as_ref()
                                .and_then(|d| d.as_bool())
                                .unwrap_or(false);
                            bools.insert(field.name.clone(), v);
                        },
                        FieldKind::Object | FieldKind::Array => {},
                    }
                }
                self.tool_test_model = Some(model);
                self.tool_test_texts = texts;
                self.tool_test_bools = bools;
                self.tool_test_result.clear();
            },
            Err(e) => self.tool_test_result = format!("form error: {e}"),
        }
        self.tool_test_model_for = self.tool_test_tool.clone();
    }

    /// Collect the form values and run the selected tool.
    pub(crate) fn run_tool_test(&mut self) {
        let Some(tool_name) = self.tool_test_tool.clone() else {
            return;
        };
        let Some(model) = self.tool_test_model.clone() else {
            return;
        };
        let mut values = Vec::new();
        for field in &model.fields {
            match field.kind {
                FieldKind::Text | FieldKind::Enum(_) => {
                    let s = self
                        .tool_test_texts
                        .get(&field.name)
                        .cloned()
                        .unwrap_or_default();
                    values.push((field.name.clone(), json!(s)));
                },
                FieldKind::Number => {
                    let s = self
                        .tool_test_texts
                        .get(&field.name)
                        .cloned()
                        .unwrap_or_default();
                    match s.trim().parse::<f64>() {
                        Ok(n) => {
                            // Emit integers for whole-number inputs so tools
                            // that read `as_u64`/
                            // `as_i64` (e.g. depth, timeout_secs)
                            // see a real integer instead of a float.
                            if n.fract() == 0.0 && n >= 0.0 && n <= u64::MAX as f64 {
                                values.push((field.name.clone(), json!(n as u64)));
                            } else {
                                values.push((field.name.clone(), json!(n)));
                            }
                        },
                        Err(_) => {
                            self.tool_test_result = format!("invalid number for '{}'", field.name);
                            return;
                        },
                    }
                },
                FieldKind::Boolean => {
                    let b = *self.tool_test_bools.get(&field.name).unwrap_or(&false);
                    values.push((field.name.clone(), json!(b)));
                },
                FieldKind::Object | FieldKind::Array => {},
            }
        }
        let args = match model.to_arguments(&values) {
            Ok(args) => args,
            Err(e) => {
                self.tool_test_result = format!("arguments error: {e}");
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
        self.tool_test_result = match result {
            Some(Ok(text)) => text,
            Some(Err(e)) => format!("error: {e}"),
            None => format!("unknown tool: {tool_name}"),
        };
    }
}
