pub mod echo;
mod labels;
mod shortcuts;

use crate::{
    config::Config,
    modules::{ModuleId, context::InvocationContext},
};
use anyhow::Result;
pub use echo::{TIMER, UPDATE};
pub use labels::{Operation, Outcome, Source};
pub use shortcuts::Shortcut;
use windows::Win32::Foundation::{HWND, LPARAM};

pub struct Presentation {
    owner: HWND,
    echo: echo::Echo,
}

impl Presentation {
    pub fn new(owner: HWND) -> Self {
        Self {
            owner,
            echo: Default::default(),
        }
    }

    pub fn sync(&mut self, cfg: &Config, running: bool) -> Result<()> {
        self.echo.sync(self.owner, cfg, running)
    }
    pub fn tick(&mut self, cfg: &Config) -> Result<()> {
        self.echo.tick(self.owner, cfg)
    }

    pub fn update(&mut self, cfg: &Config) -> Result<()> {
        self.echo.update(self.owner, cfg)
    }

    pub fn claim_hotkey(&mut self, params: LPARAM, cfg: &Config) -> Result<()> {
        self.echo.claim_hotkey(params, cfg)
    }

    #[cfg(feature = "settings-ui")]
    pub fn preview(&mut self, cfg: &Config) -> Result<()> {
        self.echo.preview(self.owner, cfg)
    }

    pub fn active(&self) -> bool {
        self.echo.enabled
    }

    pub fn emit(
        &mut self,
        cfg: &Config,
        ctx: &InvocationContext,
        source: &Source,
        action: Operation,
        outcome: Outcome,
    ) -> Result<()> {
        let name = &ctx.process_name;
        if self.active()
            && cfg.live_echo.actions
            && cfg.recording_privacy.is_none()
            && !name.is_empty()
            && cfg.enabled_for(ModuleId::LiveEcho, name)
        {
            let title = source.title(action);
            self.echo.show(
                self.owner,
                ctx.open_cursor_pos,
                cfg,
                &title,
                outcome != Outcome::Failed,
            )?;
        }
        Ok(())
    }
}

impl Drop for Presentation {
    fn drop(&mut self) {
        self.echo.reset(self.owner);
    }
}
