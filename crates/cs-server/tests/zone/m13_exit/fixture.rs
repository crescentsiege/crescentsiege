use super::*;

pub(super) fn synthetic() -> BuiltRelease {
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "boards",
            "[sale_board]
fees.sell=7
trade_fee=9",
        )),

        extra_files: BTreeMap::from([
            ("profile/rules/regen.luau", NO_REGEN),
            (
                "profile/rules/m13_stall.luau",
                "return { stall_fee = function(_, _, _, count) return count + 1 end }",
            ),
            (
                "tables/levels.toml",
                "[[row]]\nlevel=1\nexperience=10\n[[row]]\nlevel=2\nexperience=20\n[[row]]\nlevel=3\nexperience=30",
            ),
            (
                "tables/items.toml",
                "[[row]]\nid=501\nname='test.item'\nstack_max=20\n[[row]]\nid=502\nname='test.item'\nstack_max=20",
            ),
            ("tables/npc_templates.toml", "[[row]]\nid=7\nkind='npc'\nnation=1"),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid=7\nmenu=1\naggression='peaceful'",
            ),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='fortune',action='fortune'}]",
            ),
            (
                "zones/synthetic.cszsrv",
                "format=1\nstart={position=[12.0,0.0,12.0],heading=0.0}\n[[spawn]]\ntemplate=7\nposition=[12.0,0.0,12.0]",
            ),
            ("tables/skills.toml", SKILLS),
            ("tables/skill_effects.toml", EFFECTS),
            (
                "tables/form_choices.toml",
                "[[row]]\nid=1\nlist=1\nname='test.item'\ngroup=2\nskill=602",
            ),
            ("tables/forms.toml", "[[row]]\nid=1"),
            ("tables/statuses.toml", "[[row]]\nid=1\nkey='exit_form'"),
            (
                "tables/fortunes.toml",
                "[[row]]\nid=1\ncard=1\nstars=1\ntitle='test.item'\ntext='test.item'",
            ),
            (
                "tables/fortune_weights.toml",
                "[[row]]\nfortune=1\nweight=10\nskill=603",
            ),
            (
                "tables/fortune_cards.toml",
                "[[row]]\ncard=1\npicture='textures/rgba8_mips.ktx2'",
            ),
        ]),
        asset_roles: BTreeMap::from([
            ("tables/fortune_cards.cstbl", PackRole::Client),
            ("tables/fortune_weights.cstbl", PackRole::Server),
        ]),
        ..Default::default()
    })
}

const SKILLS: &str = "
[[row]]
id=601
name='test.item'
aim='self'
affects='self'
item=501
item_count=1
[[row]]
id=602
name='test.item'
aim='self'
affects='self'
item=502
item_count=1
[[row]]
id=603
name='test.item'
aim='self'
affects='self'
";

const EFFECTS: &str = "
[[row]]
skill=601
order=0
kind='choice'
choice_list=1
[[row]]
skill=602
order=0
kind='transform'
status=1
form=1
duration=60.0
[[row]]
skill=603
order=0
kind='spell'
amount=1
";
