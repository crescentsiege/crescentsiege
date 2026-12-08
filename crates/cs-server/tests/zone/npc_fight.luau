return {
    hit_chance = function(attacker, target, action, rng)
        assert(attacker.id ~= target.id and attacker.hp > 0 and target.hp > 0)
        assert(rng:real() < 1)
        return "normal"
    end,

    damage = function(attacker, target, action, rng)
        local damage = {hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
        if attacker.kind == "player" then
            local template = target.template.id
            if template == 2 or template == 3 then
                damage.hp = target.hp_max * 0.6
            elseif template == 4 then
                damage.hp = 80
            elseif template == 5 or template == 6 then
                damage.stun = 0.4
            elseif template == 8 then
                damage.hp = 50
            end
        elseif attacker.template.id == 99 then
            damage.hp = target.hp_max
        elseif action.kind == "strike" and action.action == 0 then
            damage.hp = 2
        elseif action.kind == "ranged" and action.action == 17 then
            damage.hp = 3
        elseif action.kind == "special" and (action.action == 23 or action.action == 24) then
            damage.hp = 4 + math.floor(rng:real() * 3)
        end
        return damage
    end,

    npc_action = function(npc, target, rng)
        assert(npc.state == "fighting" and target.kind == "player")
        assert(rng:real() < 1)
        if npc.template.id == 8 then
            return {kind = "special", action = 99, extra_delay = 10}
        end
        if npc.template.id == 7 then
            if target.hp == target.hp_max then
                return {kind = "special", action = 23, area = false, extra_delay = 0.2}
            end
            return {kind = "special", action = 24, area = true, extra_delay = 0.4}
        end
        return {kind = "strike"}
    end,

    npc_heal = function(healer, patient)
        assert(healer.state == "healing" and healer.nation == patient.nation)
        if healer.template.id == 8 then
            return -1
        end
        return 500
    end,
}
