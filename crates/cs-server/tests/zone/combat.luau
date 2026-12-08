return {
    derive_stats = function(character)
        return {
            hp_max = 100, mp_max = 50,
            attack_interval = 0.4, attack_reach = 2,
            values = { attack = 14, defence = 4 }
        }
    end,

    hit_chance = function(attacker, target, action, rng)
        assert(attacker.id ~= target.id and attacker.zone == target.zone)
        assert(attacker.hp > 0 and target.hp > 0)
        assert(attacker.gm >= 0 and target.gm >= 0)
        local draw = rng:real()
        assert(draw >= 0 and draw < 1)
        if action.kind == "skill" then
            assert(action.action == 70000 and attacker.template.id == 7 and target.template.id == 8)
            return "critical"
        end
        assert(action.kind == "strike" and action.action == 0)
        if attacker.kind == "player" then
            assert(attacker.stats.attack == 14 and attacker.stats.defence == 4)
            assert(attacker.level >= 1 and (attacker.posture == "standing" or attacker.posture == "moving"))
            assert(target.template.attackable and not target.protected)
        end
        if target.kind == "monster" and target.template.id == 1 then
            assert(target.nation == 2 and target.template.body_radius == 2.5)
            if target.mp == 10 then return "miss" end
            if target.hp == 100 then return "success" end
            if target.hp >= 80 then return "critical" end
        end
        return "normal"
    end,

    damage = function(attacker, target, action, rng)
        local draw = 10 + math.floor(rng:real() * 3)
        assert(attacker.id ~= target.id and attacker.zone == target.zone)
        assert(attacker.hp > 0 and target.hp > 0)
        local result = { hp = 7, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 }
        if action.kind == "skill" then
            assert(action.action == 70000 and action.grade == "critical")
            assert(attacker.template.id == 7 and target.template.id == 8)
            result.hp = 18
            return result
        end
        assert(action.kind == "strike" and action.action == 0)
        if target.kind == "player" then
            assert(attacker.template.id == 7 and action.grade == "normal")
            result.hp = 500
            result.mp = 12
        elseif target.template.id == 1 then
            assert(attacker.kind == "player" and target.hp_max == 100 and target.mp_max == 10)
            if target.mp == 10 then
                assert(action.grade == "miss")
                result.hp, result.mp = 0, 1
            elseif target.hp == 100 then
                assert(action.grade == "success")
                result.hp = draw
            elseif target.hp >= 80 then
                assert(action.grade == "critical")
                result.hp = 20
            else
                assert(action.grade == "normal")
                result.hp = 5
            end
        elseif target.template.id == 4 then
            result.mp = 5
        elseif target.template.id == 5 then
            if attacker.kind ~= "player" then
                result.hp = 500
            elseif target.mp == 1 then
                result.hp, result.mp = 0, 1
            end
        elseif target.template.id == 6 then
            result.hp = 30
        elseif target.template.id == 8 then
            result.attacker_hp = 5
            if attacker.level == 1 then
                result.attacker_hp_loss = 8
            elseif attacker.level == 3 then
                result.attacker_hp_loss = 150
            end
        end
        return result
    end,

    regen = function(entity, context)
        if entity.kind == "player" and entity.level == 4 then
            return { hp = context.posture == "sitting" and 4 or 1, mp = 2 }
        elseif entity.kind == "monster" and entity.template.id == 6 then
            return { hp = context.in_combat and 8 or 3, mp = 0 }
        end
        return { hp = 0, mp = 0 }
    end,
}
