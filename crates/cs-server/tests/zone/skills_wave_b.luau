    experience_gain = function(_, amount) return amount * 2 end,
    death_penalty = function() return 20 end,
    resurrect_experience = function(target)
        return target.last_death ~= nil and target.last_death.source_kind ~= "player"
    end,
    resurrect_vitals = function(target, caster, skill, effect)
        if skill.id == 201 then
            assert(target.last_death.experience_loss == 20 and caster.id ~= target.id)
            return {hp = 42, mp = 10, experience = 11}
        end
        return {hp = 50, mp = 50, experience = 10}
    end,
    warp_home = function(character, rng)
        assert(character.home.start.zone == 1 and character.home.start.x == 6)
        assert(character.home.start.z == 4 and character.home.bind == nil)
        return {zone = 1, point = {x = 4, y = 0, z = 7}}
    end,
    warp_allowed = function(character, warp)
        if warp.id == 0 and warp.to_position[1] == 6 then
            return {kind = "not_allowed"}
        end
        return {kind = "ok"}
    end,
    wear_amount = function(event, character, item, amount)
        if event == "skill" then
            assert(amount == 31)
            return amount
        end
        return 0
    end,
    signed_effect = function(caster, target, skill, effect, rng)
        assert(skill.id == 207 and effect.rule == "signed_effect" and caster.id == target.id)
        return {hp = -rng:int(9, 9), mp = -3, result = "critical",
                statuses = {{status = 28, duration = 2, mods = {}}}}
    end,
