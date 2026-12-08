return {
    derive_stats = function()
        return {
            hp_max = 100, mp_max = 50,
            attack_interval = 0.25, attack_reach = 2,
            values = { attack = 10, defence = 4 },
        }
    end,
    hit_chance = function() return "normal" end,
    damage = function()
        return { hp = 1000, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 }
    end,
    kill_points = function(ctx)
        assert(ctx.war.id == 7)
        return {
            { player = ctx.killer.character_id, amount = 10 },
            { player = ctx.victim.character_id, amount = -5 },
        }
    end,
    war_reward = function(war, character, outcome, decided_by)
        assert(war.id == 7 and decided_by == "keepers" and character.online)
        if outcome == "won" then
            return { points = 0, money = 1000, items = {} }
        end
    end,
}
