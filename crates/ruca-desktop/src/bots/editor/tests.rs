use super::super::{TEMPLATES, tests::setup};
use crate::unsent::tests::asked;

#[test]
fn a_new_bot_is_asked_about_once_its_role_is_the_owner_s_own() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, ..) = setup(root.path())?;
    h.state_mut().create_bot(None);
    let (name, _, purpose) = TEMPLATES[0];
    let bot = h.state_mut().new_bot.as_mut().unwrap();
    bot.name = name.into();
    assert!(asked(&h).is_empty(), "a name alone");
    let change = |h: &mut super::super::tests::Window, text: String| {
        h.state_mut().new_bot.as_mut().unwrap().purpose = text;
        asked(h)
    };
    assert!(change(&mut h, " \n".into()).is_empty());
    assert!(change(&mut h, purpose.into()).is_empty(), "a template");
    let own = change(&mut h, format!("{purpose} And more."));
    assert_eq!(own, [format!("Bot: {name}")]);
    Ok(())
}
