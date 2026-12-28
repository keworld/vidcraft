use crate::ui::eq_panel::EqPanelAction;

#[test]
fn action_enum_is_constructible() {
    let actions = [
        EqPanelAction::None,
        EqPanelAction::SetEnabled(true),
        EqPanelAction::SetBandCount(10),
        EqPanelAction::PreviewBand { index: 0, gain_db: 1.0 },
        EqPanelAction::CommitBand { index: 0, gain_db: 1.0 },
        EqPanelAction::ResetBand(0),
        EqPanelAction::SetAutoPreamp(true),
        EqPanelAction::SetPreamp(-3.0),
        EqPanelAction::Preset("Flat".to_string()),
        EqPanelAction::Reset,
        EqPanelAction::Load,
        EqPanelAction::Save,
    ];
    assert_eq!(actions.len(), 12);
}
