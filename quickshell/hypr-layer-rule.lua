-- Alfred's floating orb (Quickshell, modules/ii/alfred): frosted glass behind it.
apply_layer_rule({
  name = "user-alfred-orb-blur",
  match = { namespace = "quickshell:alfred" },
  blur = true,
  ignore_alpha = 0.05,
})
