extends GdUnitTestSuite

## The briefing: its topics in order, and opening by itself once per lobby
## for a player who isn't ready yet.

var _code := ""
var _me: LobbyPlayer


func before_test() -> void:
	_code = Session.code
	_me = Session.me
	Briefing._opened_for.clear()


func after_test() -> void:
	Session.code = _code
	Session.me = _me
	Briefing._opened_for.clear()


func briefing() -> Briefing:
	var host: Control = auto_free(Control.new())
	add_child(host)
	return Briefing.create(host)


func test_the_topics_come_in_order() -> void:
	var headings: Array = Briefing.TOPICS.map(func(topic: Dictionary) -> String: return topic["heading"])
	assert_array(headings).contains_exactly(
		["intro: an expanded mafia experience", "the factions", "game flow and minigames"])
	var icons: Array = Briefing.ICON_MEANINGS.map(func(meaning: Array) -> StringName: return meaning[0])
	assert_array(icons).contains([&"briefing", &"will", &"role"])


func test_it_opens_once_per_lobby_until_ready() -> void:
	var card := briefing()
	Session.code = "ABC234"
	Session.me = LobbyPlayer.new()
	card.open_on_joining()
	assert_bool(card.visible).is_true()
	card.close()
	card.open_on_joining()
	assert_bool(card.visible).is_false()
	# A new lobby, but this player is already ready: it stays shut.
	Session.code = "XYZ789"
	Session.me.ready = true
	card.open_on_joining()
	assert_bool(card.visible).is_false()
	assert_bool(Briefing.waiting_on_me()).is_false()


func test_a_ticked_box_looks_ticked_at_the_huds_size() -> void:
	# The HUD's glass theme draws the box 6 pixels wide; a ticked one must
	# fill its middle, not just change the border's color.
	var theme := UiTheme.system()
	var ticked: Image = theme.get_icon("checked", "CheckBox").get_image()
	var empty: Image = theme.get_icon("unchecked", "CheckBox").get_image()
	var middle := Vector2i(ticked.get_width() / 2, ticked.get_height() / 2)
	assert_float(ticked.get_pixelv(middle).a).is_equal(1.0)
	assert_float(empty.get_pixelv(middle).a).is_equal(0.0)


func test_a_tap_ticks_the_ready_box() -> void:
	var card := briefing()
	Session.code = "ABC234"
	Session.me = LobbyPlayer.new()
	card.open()
	await await_idle_frame()
	await await_idle_frame()
	var box: CheckBox = card._ready_box
	assert_bool(box.is_visible_in_tree()).is_true()
	# push_input takes window pixels, not the HUD's units.
	var at := box.get_viewport().get_final_transform() * box.get_global_rect().get_center()
	for pressed in [true, false]:
		var click := InputEventMouseButton.new()
		click.button_index = MOUSE_BUTTON_LEFT
		click.pressed = pressed
		click.position = at
		click.global_position = at
		box.get_viewport().push_input(click)
	await await_idle_frame()
	assert_bool(box.button_pressed).is_true()
