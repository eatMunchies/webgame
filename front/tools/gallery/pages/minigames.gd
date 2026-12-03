extends GalleryPage

## The night's minigame panel: the night's first countdown over the
## success-chance pie, the countdown that opens a later skill check, each
## skill check a moment into play, a decided round, a fight with both
## fighters mid-move, and the Spin a moment in.
## Filling the page, as it fills the town's part of the screen in a game.

const OVERLAY := preload("res://scenes/main/minigame_overlay.tscn")
const CHECKS := ["wheel", "typing", "memory", "flappy", "golf", "fruit", "blackjack"]
## A fight a moment in: you winding up a strike, the opponent guarding.
const FIGHT := {
	"max_hp": 3,
	"you": {"hp": 3, "staggered_ms": 0, "move": "strike", "windup_ms": 600, "lands_in_ms": 250,
		"guarding": false, "guard_raised": false, "guard_cooldown_ms": 0},
	"opponent": {"hp": 2, "staggered_ms": 0, "move": "", "windup_ms": 0, "lands_in_ms": 0,
		"guarding": true, "guard_ms": 300, "guard_raised": true, "guard_cooldown_ms": 0},
}


func _init() -> void:
	variants.append_array(["pie_intro", "countdown"])
	variants.append_array(CHECKS)
	variants.append_array(["good_round", "fight", "spin"])
	settle_frames = 40


func build(stage: Control, variant: String) -> void:
	backdrop(stage, Color("#2f3a2a"))
	var overlay: MinigameOverlay = OVERLAY.instantiate()
	overlay.intro_seconds = 3.0 if variant in ["countdown", "pie_intro"] else 0.0
	var def_name: String = variant if variant in CHECKS else "wheel"
	var defs: Array[SkillCheckDef] = [load("res://skill_checks/%s.tres" % def_name)]
	overlay.skill_checks = defs
	stage.add_child(overlay)
	overlay.set_anchors_and_offsets_preset(Control.PRESET_FULL_RECT, Control.PRESET_MODE_MINSIZE,
			Tokens.SPACE_MD)
	match variant:
		"fight":
			overlay.fight_source = func() -> Dictionary: return FIGHT
			overlay.show_minigame({"kind": "fight", "attacking": true})
		"spin":
			overlay.show_spin({"chance": 60, "success": true})
		_:
			# The pie has started for the night's first countdown, and moved since
			# for any later one.
			overlay.set_pie({"chance": 50, "change": 0} if variant == "pie_intro" else {"chance": 60, "change": 10})
			overlay.show_minigame({"kind": "skill_check", "ends_in_ms": 9000})
			if variant == "good_round":
				overlay.show_minigame({"kind": "skill_check", "ends_in_ms": 5000, "result": "passed"})
