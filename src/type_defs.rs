use rp235x_hal::gpio::bank0::*;
use rp235x_hal::gpio::*;
use rp235x_hal::{self as hal, uart};

pub type UartRx = uart::Reader<
    hal::pac::UART0,
    (
        Pin<Gpio0, FunctionUart, PullDown>,
        Pin<Gpio1, FunctionUart, PullDown>,
    ),
>;

pub type UartTx = uart::Writer<
    hal::pac::UART0,
    (
        Pin<Gpio0, FunctionUart, PullDown>,
        Pin<Gpio1, FunctionUart, PullDown>,
    ),
>;

pub type InterruptPin = Pin<Gpio6, FunctionSio<SioInput>, PullDown>;

pub type Spi = hal::spi::Spi<
    hal::spi::Enabled,
    hal::pac::SPI0,
    (
        Pin<Gpio3, FunctionSpi, PullDown>,
        Pin<Gpio4, FunctionSpi, PullDown>,
        Pin<Gpio2, FunctionSpi, PullDown>,
    ),
    8
>;

pub type CePin = Pin<Gpio7, FunctionSio<SioOutput>, PullDown>;
pub type CsnPin = Pin<Gpio5, FunctionSio<SioOutput>, PullDown>;
