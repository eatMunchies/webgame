extends GdUnitTestSuite

## The chat box sends: Enter in the box, the Send button beside it, and the
## touch prompt (which fills the box and submits it) all reach the panel. The
## HUD once lost these when the panel moved in the scene, and the chat sent
## nothing on any screen.

const HUD_SCENE := preload("res://scenes/main/hud.tscn")


func chat_panel() -> PanelContainer:
	var hud: Control = auto_free(HUD_SCENE.instantiate())
	add_child(hud)
	return hud.chat_panel


## The log's lines as text, without the badges' image characters.
func shown_lines(panel: PanelContainer) -> Array:
	var lines := []
	for line in panel.log_view.get_parsed_text().split("\n", false):
		lines.append(line.lstrip(String.chr(0xFFFC)).strip_edges())
	return lines


func test_enter_in_the_box_sends() -> void:
	var panel := chat_panel()
	assert_bool(panel.input.text_submitted.is_connected(panel._on_input_text_submitted)).is_true()


func test_the_send_button_sends() -> void:
	var panel := chat_panel()
	assert_bool(panel.send_button.pressed.is_connected(panel._on_send_button_pressed)).is_true()


func test_the_box_does_not_name_the_channel() -> void:
	# The channel (town, jail, mafia, dead) would give a player's role away.
	var panel := chat_panel()
	assert_object(panel.find_child("Channel", true, false)).is_null()


func test_a_speakers_number_is_left_to_their_badge() -> void:
	var panel := chat_panel()
	panel.log_view.clear()
	panel.show_lines([{"text": "Bram (2): I was home (all night).", "kind": "chat", "lot": 1}])
	assert_str(panel.log_view.get_parsed_text().strip_edges()).is_equal("Bram: I was home (all night).")


func test_the_machine_speaks_after_a_prompt() -> void:
	var panel := chat_panel()
	panel.log_view.clear()
	panel.show_lines([{"text": "Connected as Ada.", "kind": "system", "lot": -1}])
	assert_str(panel.log_view.get_parsed_text().strip_edges()).is_equal("> Connected as Ada.")


func test_a_seat_chip_shows_only_that_players_lines() -> void:
	var panel := chat_panel()
	panel.log_view.clear()
	panel.show_seats([{"lot": 1}, {"lot": 2}])
	panel.show_lines([
		{"text": "The game begins.", "kind": "game", "lot": -1},
		{"text": "Bram (2): I was home.", "kind": "chat", "lot": 1},
		{"text": "Cleo (3): Where was Bram?", "kind": "chat", "lot": 2},
		{"text": "Bram (2): Ask Cleo.", "kind": "chat", "lot": 1},
	])
	panel._chips[1].pressed.emit()
	assert_array(shown_lines(panel)).is_equal(["Bram: I was home.", "Bram: Ask Cleo."])
	# A line that arrives while filtered shows only if it's theirs.
	panel.show_lines([{"text": "Cleo (3): Hm.", "kind": "chat", "lot": 2}])
	assert_array(shown_lines(panel)).is_equal(["Bram: I was home.", "Bram: Ask Cleo."])
	# Tapping the same chip again shows everything.
	panel._chips[1].pressed.emit()
	assert_int(panel.filter_lot).is_equal(panel.NO_FILTER)
	assert_str(panel.log_view.get_parsed_text()).contains("Cleo: Hm.")
	assert_str(panel.log_view.get_parsed_text()).contains("The game begins.")


func test_a_filter_on_a_player_who_left_is_dropped() -> void:
	var panel := chat_panel()
	panel.show_seats([{"lot": 1}, {"lot": 2}])
	panel.set_filter(2)
	panel.show_seats([{"lot": 1}])
	assert_int(panel.filter_lot).is_equal(panel.NO_FILTER)


func test_the_chips_scroll_sideways_and_pass_swipes_on() -> void:
	var panel := chat_panel()
	var seats := []
	for lot in 15:
		seats.append({"lot": lot})
	panel.show_seats(seats)
	panel.size.x = 88
	await await_idle_frame()
	await await_idle_frame()
	var scroll: ScrollContainer = panel.chip_scroll
	# Fifteen badges don't fit 88 units: one row that scrolls, not wrapped rows.
	assert_float(panel.filter_row.size.y).is_less(Tokens.TOUCH_MIN * 1.5)
	assert_float(scroll.get_h_scroll_bar().max_value).is_greater(scroll.size.x)
	for chip: Button in panel._chips.values():
		assert_int(chip.mouse_filter).is_equal(Control.MOUSE_FILTER_PASS)
	# A mouse wheel over the row scrolls it, for a wide screen without touch.
	var wheel := InputEventMouseButton.new()
	wheel.button_index = MOUSE_BUTTON_WHEEL_DOWN
	wheel.pressed = true
	wheel.factor = 1.0
	# push_input takes window pixels, not the HUD's units.
	var at := scroll.get_viewport().get_final_transform() * scroll.get_global_rect().get_center()
	wheel.position = at
	wheel.global_position = at
	scroll.get_viewport().push_input(wheel)
	await await_idle_frame()
	assert_int(scroll.scroll_horizontal).is_greater(0)
