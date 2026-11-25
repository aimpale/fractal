pub fn after_send(value: f32) -> f32 {(value + 8.0).clamp(0.0, 100.0)}
pub fn target_for(text: &str, value: f32) -> f32 {
    match text.trim().to_lowercase().as_str() {
        "/compact" | "compact" | "сжать" => 20.0,
        "/clear" | "clear" | "очистить" => 0.0,
        _ => after_send(value),
    }
}
pub fn smooth(value: f32) -> f32 {let t = value.clamp(0.0, 1.0); t * t * (3.0 - 2.0 * t)}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn send_adds_eight_and_caps() {assert_eq!(after_send(14.0),22.0);assert_eq!(after_send(98.0),100.0);}
    #[test] fn compact_and_clear_targets() {assert_eq!(target_for("/compact",62.0),20.0);assert_eq!(target_for("сжать",62.0),20.0);assert_eq!(target_for("/clear",62.0),0.0);assert_eq!(target_for("очистить",62.0),0.0);assert_eq!(target_for("hello",14.0),22.0);}
    #[test] fn easing_is_smooth_bounded_and_symmetric() {assert_eq!(smooth(-1.0),0.0);assert_eq!(smooth(2.0),1.0);assert_eq!(smooth(0.5),0.5);assert!(smooth(0.1)<0.1);assert!((smooth(0.2)+smooth(0.8)-1.0).abs()<0.00001);}
}
