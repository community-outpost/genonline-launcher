use crate::{
    anticheat::eac::EacStatus,
    game::version::PatchStatus,
    launcher::{
        app_state::Home,
        main_page::{MainPage, Network, RuntimeState},
    },
    text::{HomeAction, HomeError, HomeFacts, HomeView, Starting, home_view, i18n::Language},
};

pub fn healthy_home() -> Home {
    Home {
        client_release: Some("240117".into()),
        channel_release: None,
        patch: PatchStatus::Recognized("1.0.1".into()),
        patch_enabled: true,
        patch_pack_repair: false,
        anticheat_provider: "easyanticheat".into(),
        anticheat_available: true,
        anticheat_choice: "easyanticheat",
        anticheat_installed: vec!["easyanticheat"],
        new_client: false,
        eos_p2p: true,
        eos_plugin_installed: false,
        eac_launcher: Some(crate::game::launch::EacLauncherFile {
            name: "genonline_zerohour_protected.exe".into(),
            present: true,
        }),
    }
}

pub fn online_page() -> MainPage {
    MainPage {
        network: Network::Online,
        runtime: RuntimeState::Ready,
        ..MainPage::default()
    }
}

/// The home view of a page with a healthy installation and a running anti-cheat service.
pub fn view_of(page: &MainPage) -> HomeView {
    let (home, service) = (healthy_home(), EacStatus::Installed);
    home_view(
        page,
        &HomeFacts {
            installation: Some(&home),
            eac_service: Some(&service),
            ..HomeFacts::default()
        },
        Language::English,
    )
}

/// The page and facts of one home state, healthy and online unless a row changes them.
#[derive(Clone)]
pub struct Case {
    pub page: MainPage,
    pub home: Option<Home>,
    pub service: Option<EacStatus>,
    pub eac_busy: bool,
    pub eac_error: Option<&'static str>,
    pub error: Option<HomeError>,
    pub starting: Option<Starting>,
    pub stop_armed: bool,
    pub stopped: Option<std::time::Duration>,
    pub other_running: Option<&'static str>,
    pub release: Option<&'static str>,
    pub test_channel: bool,
}

impl Case {
    pub fn new() -> Self {
        Self {
            page: online_page(),
            home: Some(healthy_home()),
            service: Some(EacStatus::Installed),
            eac_busy: false,
            eac_error: None,
            error: None,
            starting: None,
            stop_armed: false,
            stopped: None,
            other_running: None,
            release: Some("2026.11.0 rc.1"),
            test_channel: true,
        }
    }

    pub fn page(mut self, change: impl FnOnce(&mut MainPage)) -> Self {
        change(&mut self.page);
        self
    }

    pub fn home(mut self, change: impl FnOnce(&mut Home)) -> Self {
        change(self.home.as_mut().unwrap());
        self
    }

    pub fn view(&self, language: Language) -> HomeView {
        home_view(
            &self.page,
            &HomeFacts {
                installation: self.home.as_ref(),
                eac_service: self.service.as_ref(),
                eac_busy: self.eac_busy,
                eac_error: self.eac_error,
                error: self.error.as_ref(),
                game: "Zero Hour",
                release: self.release,
                test_channel: self.test_channel,
                starting: self.starting,
                stop_armed: self.stop_armed,
                stopped: self.stopped,
                other_running: self.other_running,
            },
            language,
        )
    }
}

pub type Shown = (
    String,
    bool,
    HomeAction,
    String,
    &'static str,
    Option<(String, HomeAction, bool)>,
);

pub fn shown(view: &HomeView) -> Shown {
    (
        view.primary.clone(),
        view.primary_enabled,
        view.action,
        view.line.clone(),
        view.tone,
        view.link
            .as_ref()
            .map(|link| (link.label.clone(), link.action, link.enabled)),
    )
}

pub fn row(
    button: &str,
    enabled: bool,
    action: HomeAction,
    line: &str,
    tone: &'static str,
    link: Option<(&str, HomeAction)>,
) -> Shown {
    (
        button.into(),
        enabled,
        action,
        line.into(),
        tone,
        link.map(|(label, action)| (label.into(), action, true)),
    )
}
