use std::{collections::VecDeque, path::Path};

use jiguang_core::{
    context::ModelRequest,
    model::{ModelAdapter, ModelError, ModelErrorKind, ModelReply, ModelTurn},
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(untagged)]
enum ScriptEntry {
    Turn(ModelTurn),
    Error {
        error: ModelErrorKind,
        message: String,
    },
}

pub struct ScriptedModel(VecDeque<ScriptEntry>);

impl ScriptedModel {
    pub fn new(turns: impl IntoIterator<Item = ModelTurn>) -> Self {
        Self(turns.into_iter().map(ScriptEntry::Turn).collect())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        use std::io::Read;
        let file = std::fs::File::open(path).map_err(|error| format!("Fake script: {error}"))?;
        let mut contents = Vec::new();
        file.take(4 * 1024 * 1024 + 1)
            .read_to_end(&mut contents)
            .map_err(|error| format!("Fake script: {error}"))?;
        if contents.len() > 4 * 1024 * 1024 {
            return Err("Fake script exceeds 4 MiB.".into());
        }
        serde_json::from_slice(&contents)
            .map(Self)
            .map_err(|error| format!("Fake script: {error}"))
    }
}

impl ModelAdapter for ScriptedModel {
    fn client_id(&self) -> &'static str {
        "jiguang-fake-v1"
    }

    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError> {
        serde_json::to_vec(request)
            .map_err(|error| ModelError::new(ModelErrorKind::Permanent, error.to_string()))
    }

    async fn next_turn(
        &mut self,
        _: Vec<u8>,
        _: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError> {
        match self.0.pop_front() {
            Some(ScriptEntry::Turn(turn)) => Ok(ModelReply {
                turn,
                usage: None,
                assistant_replay: None,
            }),
            Some(ScriptEntry::Error { error, message }) => Err(ModelError::new(error, message)),
            None => Err(ModelError::new(
                ModelErrorKind::Permanent,
                "The fake model script ran out of turns.",
            )),
        }
    }
}
