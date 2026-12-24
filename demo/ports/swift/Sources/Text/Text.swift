public struct EmptyList: Error {}

public func slug(text: String) -> String {
    var out = ""
    var dash = false
    for scalar in text.unicodeScalars {
        let v = scalar.value
        let c = v >= 65 && v <= 90 ? v + 32 : v
        if (c >= 97 && c <= 122) || (c >= 48 && c <= 57) {
            if dash { out.append("-") }
            out.unicodeScalars.append(Unicode.Scalar(UInt8(c)))
            dash = false
        } else if !out.isEmpty {
            dash = true
        }
    }
    return out
}

public func gcd(a: Int64, b: Int64) -> Int64 {
    var x = a
    var y = b
    while y != 0 {
        let r = y == -1 ? 0 : x % y
        x = y
        y = r
    }
    return x
}

public func mean(xs: [Double]) throws -> Double {
    if xs.isEmpty { throw EmptyList() }
    var sum = 0.0
    for x in xs { sum += x }
    return sum / Double(xs.count)
}
